//! Composer send, reply/quote, rich formatting, attachment queue, clipboard paste, and file upload actions.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use gpui::{App, AsyncApp};
use zalo_content::text::mentions::extract_outbound_mentions;
use zalo_domain::i18n::t;
use zalo_domain::model as domain;

use crate::AppRegistry;
use crate::actions::chat_helpers::{dedupe_messages, msg_url, sync_thread_preview};
pub use crate::actions::chat_send_folder::{pick_folder, send_contact_card, send_folders_now};
pub(crate) use crate::actions::chat_send_guard::ensure_can_send_in_thread;
use crate::actions::chat_send_guard::{
    apply_retry_failure_on_messages, apply_retry_success_ids, begin_retry_on_messages,
    build_optimistic_sent_message, compile_draft_with_shortcodes, plan_outbound_text_chunks,
};
pub use crate::actions::chat_send_guard::{can_send_in_thread, is_thread_send_locked};
use crate::actions::{lang_of, now_ms, toast_async_if_guard};
use crate::runtime::{
    cleanup_paste_temp_files_bg, is_image_path, is_managed_paste_temp_file, pick_files_native,
    read_clipboard_media_async, spawn_bg,
};
use crate::stores::types::{AppEvent, ChatScrollRequest, PendingAttachment};

static FAILED_MSG_SEQ: AtomicU64 = AtomicU64::new(1);

async fn dispatch_pending_payload(
    engine: &zalo_engine::ZaloEngine,
    tid: &str,
    payload: &domain::PendingSendPayload,
) -> Result<domain::SentMessageAck, String> {
    let m_opt = (!payload.mentions.is_empty()).then_some(payload.mentions.as_slice());
    engine
        .messaging()
        .send_text_styled_ack(
            tid,
            &payload.text,
            payload.quote.as_ref(),
            m_opt,
            &payload.styles,
        )
        .await
}

fn resolve_group_members_with_aliases(
    reg: &AppRegistry,
    tid: &str,
    cx: &App,
) -> Vec<domain::GroupMember> {
    let mut members = {
        let info = reg.info.read(cx);
        if info.group_info.id == tid {
            info.group_info.members.clone()
        } else if let Some(cached) = info.group_info_cache.get(tid) {
            cached.members.clone()
        } else {
            Vec::new()
        }
    };
    let social = reg.social.read(cx);
    for m in &mut members {
        if let Some(alias) = social.alias_of(&m.uid) {
            m.name = alias.to_string();
        }
    }
    members
}

fn format_upload_error(err: &str, lang: zalo_domain::i18n::Lang, file_name: &str) -> String {
    if let Some(uerr) = domain::UploadError::from_wire_string(err) {
        uerr.format_user_message(lang, file_name)
    } else if lang.is_en() {
        format!("Failed to send {file_name}: {err}")
    } else {
        format!("Gửi {file_name} thất bại: {err}")
    }
}

pub fn send_text_now(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let Some(tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };
    if !ensure_can_send_in_thread(&reg, &tid, cx) {
        return;
    }
    let has_attachments = !reg.composer.read(cx).pending_attachments.is_empty();
    if has_attachments {
        send_pending_with_caption(cx);
        return;
    }
    let (draft, fmt) = {
        let c = reg.composer.read(cx);
        (c.draft.clone(), c.composer_fmt.clone())
    };
    let (text, rich_spans) = compile_draft_with_shortcodes(&fmt, &draft, &reg.engine);
    if text.trim().is_empty() {
        return;
    }
    let persist_fmt_open = reg.settings.read(cx).shell_settings.composer_fmt_open;
    let default_style = reg
        .settings
        .read(cx)
        .shell_settings
        .composer_default_style
        .clone();
    reg.composer.update(cx, |c, cx| {
        c.draft.clear();
        c.composer_fmt.clear_content();
        c.composer_fmt
            .apply_default_style_tokens(default_style.as_deref());
        c.composer_fmt_open = persist_fmt_open;
        c.draft_save_seq = c.draft_save_seq.wrapping_add(1);
        cx.emit(AppEvent::ComposerSetDraft(String::new()));
        cx.notify();
    });
    send_text_payload(text, rich_spans, cx);
}

pub fn send_text_payload(text: String, rtf_spans: Vec<domain::RtfStyleSpan>, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || text.trim().is_empty() {
        return;
    }
    let Some(tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };
    if !ensure_can_send_in_thread(&reg, &tid, cx) {
        return;
    }
    let reply = reg.composer.update(cx, |c, cx| {
        let r = c.reply_to.take();
        if r.is_some() {
            cx.notify();
        }
        r
    });
    send_text_payload_to_thread(tid, text, rtf_spans, reply, true, cx);
}

/// Send a plain or quoted reply directly to `tid` (used by the standalone Media Viewer composer
/// without disturbing the main window's active thread or composer draft).
pub fn send_quoted_reply_to_thread(
    tid: String,
    text: String,
    reply: Option<domain::Message>,
    cx: &mut App,
) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || tid.trim().is_empty() || text.trim().is_empty() {
        return;
    }
    if !ensure_can_send_in_thread(&reg, &tid, cx) {
        return;
    }
    let (compiled, spans) =
        compile_draft_with_shortcodes(&crate::stores::ComposerFmt::default(), &text, &reg.engine);
    if compiled.trim().is_empty() {
        return;
    }
    send_text_payload_to_thread(tid, compiled, spans, reply, false, cx);
}

fn send_text_payload_to_thread(
    tid: String,
    text: String,
    rtf_spans: Vec<domain::RtfStyleSpan>,
    reply: Option<domain::Message>,
    clear_thread_draft: bool,
    cx: &mut App,
) {
    let reg = AppRegistry::cloned(cx);
    let my_uid = reg.session.read(cx).effective_uid().to_string();
    let my_name = reg.session.read(cx).me.name.clone();
    let is_group = reg
        .conversation
        .read(cx)
        .threads
        .iter()
        .find(|t| t.id == tid)
        .is_some_and(|t| t.group);
    let outbound_mentions: Vec<domain::MentionSpan> = if is_group && text.contains('@') {
        let members = resolve_group_members_with_aliases(&reg, &tid, cx);
        extract_outbound_mentions(&text, &members)
    } else {
        Vec::new()
    };
    let guard = reg.session_guard(cx);

    let send_quote = reply.as_ref().map(|q| domain::SendQuote {
        from_uid: if q.mine {
            my_uid.clone()
        } else {
            q.sender_uid.clone()
        },
        owner: q.sender.clone(),
        msg_id: q.id.clone(),
        cli_id: q.cli_id.clone(),
        msg_type: q.kind.clone(),
        msg: q.text.clone(),
        ts: q.ts,
        attach: q.attachment.clone(),
    });
    let reply_meta = reply.as_ref().map(|q| domain::QuoteMeta {
        owner: q.sender.clone(),
        owner_id: q.sender_uid.clone(),
        msg: q.text.clone(),
        msg_id: q.id.clone(),
        cli_id: q.cli_id.clone(),
        ts: q.ts,
        thumb: q
            .attachment
            .as_ref()
            .map(|a| a.thumb.clone())
            .unwrap_or_default(),
        media_type: q.kind.clone(),
    });

    let chunks =
        plan_outbound_text_chunks(&text, &rtf_spans, &outbound_mentions, send_quote.as_ref());

    cx.spawn(async move |cx: &mut AsyncApp| {
        if clear_thread_draft {
            let eng_draft = Arc::clone(&reg.engine);
            let tid_draft = tid.clone();
            let draft_gen = guard.session_gen;
            spawn_bg(async move {
                let _ = tokio::task::spawn_blocking(move || {
                    if eng_draft.current_session_gen() == draft_gen {
                        let _ = eng_draft.messaging().delete_thread_draft(&tid_draft);
                    }
                })
                .await;
            });
        }

        let mut first_chunk = true;
        let mut iter = chunks.into_iter();
        while let Some(chunk) = iter.next() {
            let valid = cx.update(|cx| guard.is_valid(reg.session.read(cx)));
            if !valid {
                return;
            }
            let engine = Arc::clone(&reg.engine);
            let tid_bg = tid.clone();
            let chunk_bg = chunk.clone();
            let res =
                spawn_bg(
                    async move { dispatch_pending_payload(&engine, &tid_bg, &chunk_bg).await },
                )
                .await;

            let quote_for_msg = if first_chunk {
                reply_meta.clone()
            } else {
                None
            };
            first_chunk = false;

            match res {
                Ok(Ok(ack)) => {
                    let sent_ts = if ack.ts_ms > 0 { ack.ts_ms } else { now_ms() };
                    let sent = build_optimistic_sent_message(
                        (ack.cli_id, ack.msg_id),
                        chunk,
                        &my_uid,
                        &my_name,
                        quote_for_msg,
                        sent_ts,
                    );
                    cx.update(|cx| {
                        if !guard.is_valid(reg.session.read(cx)) {
                            return;
                        }
                        if reg.conversation.read(cx).active.as_deref() == Some(tid.as_str()) {
                            reg.chat.update(cx, |c, cx| {
                                c.messages.push(sent);
                                dedupe_messages(&mut c.messages);
                                c.at_bottom = true;
                                c.unread_below = 0;
                                c.scroll_seq = c.scroll_seq.wrapping_add(1);
                                c.scroll_request = Some(ChatScrollRequest::Bottom);
                                cx.emit(AppEvent::ScrollChatBottom);
                                cx.notify();
                            });
                            let msgs = reg.chat.read(cx).messages.clone();
                            reg.conversation.update(cx, |c, cx| {
                                if sync_thread_preview(&mut c.threads, &tid, &msgs) {
                                    cx.notify();
                                }
                            });
                        }
                    });
                }
                Ok(Err(err_msg)) => {
                    push_failed_chunks(
                        &FailedChunkCtx {
                            reg: &reg,
                            guard: &guard,
                            tid: &tid,
                            my_uid: &my_uid,
                            my_name: &my_name,
                            first_quote: quote_for_msg,
                        },
                        std::iter::once(chunk).chain(iter),
                        err_msg,
                        cx,
                    );
                    break;
                }
                Err(join_err) => {
                    push_failed_chunks(
                        &FailedChunkCtx {
                            reg: &reg,
                            guard: &guard,
                            tid: &tid,
                            my_uid: &my_uid,
                            my_name: &my_name,
                            first_quote: quote_for_msg,
                        },
                        std::iter::once(chunk).chain(iter),
                        join_err.to_string(),
                        cx,
                    );
                    break;
                }
            }
        }
    })
    .detach();
}

struct FailedChunkCtx<'a> {
    reg: &'a AppRegistry,
    guard: &'a crate::runtime::SessionSnapshotGuard,
    tid: &'a str,
    my_uid: &'a str,
    my_name: &'a str,
    first_quote: Option<domain::QuoteMeta>,
}

fn push_failed_chunks(
    ctx: &FailedChunkCtx<'_>,
    chunks: impl Iterator<Item = domain::PendingSendPayload>,
    err_msg: String,
    cx: &mut AsyncApp,
) {
    let base_ts = now_ms();
    let mut failed_msgs = Vec::new();
    for (idx, chunk) in chunks.enumerate() {
        let seq = FAILED_MSG_SEQ.fetch_add(1, Ordering::Relaxed);
        failed_msgs.push(domain::Message {
            id: String::new(),
            cli_id: format!("local-failed-{base_ts}-{seq}"),
            text: chunk.text.clone(),
            ts: base_ts + idx as i64,
            mine: true,
            sender: ctx.my_name.to_string(),
            sender_uid: ctx.my_uid.to_string(),
            kind: "webchat".into(),
            quote: if idx == 0 {
                ctx.first_quote.clone()
            } else {
                None
            },
            mentions: chunk.mentions.clone(),
            pending: false,
            failed: true,
            failed_payload: Some(chunk),
            ..Default::default()
        });
    }
    cx.update(|cx| {
        if !ctx.guard.is_valid(ctx.reg.session.read(cx)) {
            return;
        }
        if ctx.reg.conversation.read(cx).active.as_deref() == Some(ctx.tid) {
            ctx.reg.chat.update(cx, |c, cx| {
                c.messages.extend(failed_msgs);
                c.at_bottom = true;
                c.scroll_seq = c.scroll_seq.wrapping_add(1);
                c.scroll_request = Some(ChatScrollRequest::Bottom);
                cx.emit(AppEvent::ScrollChatBottom);
                cx.notify();
            });
        }
        ctx.reg.show_toast(err_msg, true, cx);
    });
}

/// Retry sending a failed outbound message identified by `msg_key` in `thread_id`.
pub fn retry_failed_message(thread_id: String, msg_key: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked || thread_id.trim().is_empty() {
        return;
    }
    if !ensure_can_send_in_thread(&reg, &thread_id, cx) {
        return;
    }
    let my_uid = reg.session.read(cx).effective_uid().to_string();
    let payload_opt = reg.chat.update(cx, |c, cx| {
        let payload = begin_retry_on_messages(&mut c.messages, &msg_key, &my_uid);
        if payload.is_some() {
            cx.notify();
        }
        payload
    });
    let Some(payload) = payload_opt else {
        return;
    };
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let tid_bg = thread_id.clone();
        let payload_bg = payload.clone();
        let res =
            spawn_bg(async move { dispatch_pending_payload(&engine, &tid_bg, &payload_bg).await })
                .await;
        cx.update(|cx| {
            if !guard.is_valid(reg.session.read(cx)) {
                return;
            }
            match res {
                Ok(Ok(ack)) => {
                    let sent_ts = if ack.ts_ms > 0 { ack.ts_ms } else { now_ms() };
                    if reg.conversation.read(cx).active.as_deref() == Some(thread_id.as_str()) {
                        reg.chat.update(cx, |c, cx| {
                            if let Some(m) = c.messages.iter_mut().find(|m| {
                                crate::actions::chat_helpers::msg_key(m) == msg_key
                                    || m.cli_id == msg_key
                                    || m.id == msg_key
                            }) {
                                apply_retry_success_ids(m, (ack.cli_id, ack.msg_id), sent_ts);
                            }
                            dedupe_messages(&mut c.messages);
                            cx.notify();
                        });
                        let msgs = reg.chat.read(cx).messages.clone();
                        reg.conversation.update(cx, |c, cx| {
                            if sync_thread_preview(&mut c.threads, &thread_id, &msgs) {
                                cx.notify();
                            }
                        });
                    }
                }
                Ok(Err(err)) => {
                    if reg.conversation.read(cx).active.as_deref() == Some(thread_id.as_str()) {
                        reg.chat.update(cx, |c, cx| {
                            apply_retry_failure_on_messages(&mut c.messages, &msg_key);
                            cx.notify();
                        });
                    }
                    reg.show_toast(err, true, cx);
                }
                Err(err) => {
                    if reg.conversation.read(cx).active.as_deref() == Some(thread_id.as_str()) {
                        reg.chat.update(cx, |c, cx| {
                            apply_retry_failure_on_messages(&mut c.messages, &msg_key);
                            cx.notify();
                        });
                    }
                    reg.show_toast(err.to_string(), true, cx);
                }
            }
        });
    })
    .detach();
}

/// Classify dropped or pasted local paths off the UI thread into regular files (queued in the
/// composer attachment strip) and directories (packaged & sent as Zalo PC folder archives).
pub fn handle_dropped_or_pasted_paths(paths: Vec<String>, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked || paths.is_empty() {
        return;
    }
    let Some(tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };
    if !ensure_can_send_in_thread(&reg, &tid, cx) {
        return;
    }
    let guard = reg.session_guard(cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let (files, dirs) = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                let mut files = Vec::new();
                let mut dirs = Vec::new();
                for raw in paths {
                    let trimmed = raw.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let Ok(meta) = std::fs::metadata(trimmed) else {
                        continue;
                    };
                    if meta.is_dir() {
                        if !dirs.iter().any(|d| d == trimmed) {
                            dirs.push(trimmed.to_string());
                        }
                    } else if meta.is_file() && !files.iter().any(|f| f == trimmed) {
                        files.push(trimmed.to_string());
                    }
                }
                (files, dirs)
            })
            .await
            .unwrap_or_default()
        })
        .await
        .unwrap_or_default();

        cx.update(|cx| {
            let s = reg.session.read(cx);
            if !guard.is_valid(s) || s.app_locked {
                return;
            }
            if !files.is_empty() {
                queue_pending_files(files, cx);
            }
            if !dirs.is_empty() {
                send_folders_now(dirs, cx);
            }
        });
    })
    .detach();
}

pub fn queue_pending_files(paths: Vec<String>, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if paths.is_empty() {
        return;
    }
    reg.composer.update(cx, |c, cx| {
        for path in paths {
            let pb = PathBuf::from(&path);
            if is_managed_paste_temp_file(&pb) {
                c.track_paste_temp(pb);
            }
            if c.pending_attachments.iter().any(|p| p.path == path) {
                continue;
            }
            let p = Path::new(&path);
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| path.clone());
            let is_image = is_image_path(&path);
            let preview_url = if is_image {
                format!("file://{path}")
            } else {
                String::new()
            };
            c.pending_attachments.push(PendingAttachment {
                path,
                name,
                preview_url,
                is_image,
            });
        }
        cx.emit(AppEvent::FocusComposer);
        cx.notify();
    });
}

pub fn remove_pending_attachment(index: usize, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let to_delete = reg.composer.update(cx, |c, cx| {
        if index < c.pending_attachments.len() {
            let removed = c.pending_attachments.remove(index);
            cx.notify();
            c.take_unreferenced_paste_temps(&[PathBuf::from(removed.path)])
        } else {
            Vec::new()
        }
    });
    cleanup_paste_temp_files_bg(to_delete);
}

pub fn clear_pending_attachments(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let to_delete = reg.composer.update(cx, |c, cx| {
        if !c.pending_attachments.is_empty() {
            let drained: Vec<PathBuf> = c
                .pending_attachments
                .drain(..)
                .map(|a| PathBuf::from(a.path))
                .collect();
            cx.notify();
            c.take_unreferenced_paste_temps(&drained)
        } else {
            Vec::new()
        }
    });
    cleanup_paste_temp_files_bg(to_delete);
}

pub fn send_pending_with_caption(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let Some(tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };
    if !ensure_can_send_in_thread(&reg, &tid, cx) {
        return;
    }
    let persist_fmt_open = reg.settings.read(cx).shell_settings.composer_fmt_open;
    let default_style = reg
        .settings
        .read(cx)
        .shell_settings
        .composer_default_style
        .clone();
    let (paths, draft, fmt) = reg.composer.update(cx, |c, cx| {
        let paths: Vec<String> = c.pending_attachments.drain(..).map(|a| a.path).collect();
        let draft = std::mem::take(&mut c.draft);
        let fmt = c.composer_fmt.clone();
        c.composer_fmt.clear_content();
        c.composer_fmt
            .apply_default_style_tokens(default_style.as_deref());
        c.composer_fmt_open = persist_fmt_open;
        c.draft_save_seq = c.draft_save_seq.wrapping_add(1);
        cx.emit(AppEvent::ComposerSetDraft(String::new()));
        cx.notify();
        (paths, draft, fmt)
    });

    let (text, spans) = compile_draft_with_shortcodes(&fmt, &draft, &reg.engine);
    let trimmed_text = text.trim();
    if paths.len() == 1 && is_image_path(&paths[0]) && !trimmed_text.is_empty() && spans.is_empty()
    {
        let is_group = reg
            .conversation
            .read(cx)
            .threads
            .iter()
            .find(|t| t.id == tid)
            .is_some_and(|t| t.group);
        let mentions = if is_group && trimmed_text.contains('@') {
            let members = resolve_group_members_with_aliases(&reg, &tid, cx);
            extract_outbound_mentions(trimmed_text, &members)
        } else {
            Vec::new()
        };
        send_image_with_caption_and_mentions(
            tid,
            paths[0].clone(),
            trimmed_text.to_string(),
            mentions,
            cx,
        );
        return;
    }

    if !paths.is_empty() {
        send_files_now(paths, cx);
    }
    if !trimmed_text.is_empty() {
        send_text_payload(text, spans, cx);
    }
}

fn send_image_with_caption_and_mentions(
    tid: String,
    path: String,
    caption: String,
    mentions: Vec<domain::MentionSpan>,
    cx: &mut App,
) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let tid_bg = tid.clone();
        let path_bg = path.clone();
        let res = spawn_bg(async move {
            let m_opt = (!mentions.is_empty()).then_some(mentions.as_slice());
            engine
                .media()
                .send_file_with_caption_and_mentions(&tid_bg, &path_bg, &caption, None, m_opt)
                .await
        })
        .await;
        let to_cleanup = cx.update(|cx| {
            reg.composer.update(cx, |c, _| {
                c.take_unreferenced_paste_temps(&[PathBuf::from(&path)])
            })
        });
        cleanup_paste_temp_files_bg(to_cleanup);
        match res {
            Ok(Ok(_cli_id)) => {
                cx.update(|cx| {
                    if guard.is_valid(reg.session.read(cx))
                        && reg.conversation.read(cx).active.as_deref() == Some(tid.as_str())
                    {
                        crate::actions::chat::reload_chat_keep_scroll(tid.clone(), cx);
                        reg.chat.update(cx, |_, cx| {
                            cx.emit(AppEvent::ScrollChatBottom);
                        });
                    }
                });
            }
            Ok(Err(err)) => {
                let lang = lang_of(&reg, cx);
                let name = Path::new(&path)
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| path.clone());
                let msg = format_upload_error(&err, lang, &name);
                toast_async_if_guard(&reg, &guard, msg, true, cx);
            }
            Err(err) => toast_async_if_guard(&reg, &guard, err.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn pick_file(cx: &mut App) {
    pick_files_inner(false, cx);
}

pub fn pick_image(cx: &mut App) {
    pick_files_inner(true, cx);
}

fn pick_files_inner(images_only: bool, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let lang = reg.lang(cx);
    let guard = reg.session_guard(cx);
    let title = if images_only {
        t(lang, "Chọn hình ảnh hoặc video", "Select image or video").to_string()
    } else {
        t(lang, "Chọn tệp để gửi", "Select file to send").to_string()
    };

    cx.spawn(async move |cx: &mut AsyncApp| {
        let paths = spawn_bg(async move { pick_files_native(&title, images_only, true).await })
            .await
            .unwrap_or_default();

        if paths.is_empty() {
            return;
        }
        cx.update(|cx| {
            if guard.is_valid(reg.session.read(cx)) {
                queue_pending_files(paths, cx);
            }
        });
    })
    .detach();
}

pub fn send_quick_like(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let Some(tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };
    if !ensure_can_send_in_thread(&reg, &tid, cx) {
        return;
    }
    send_text_payload("/-strong".to_string(), Vec::new(), cx);
}

/// Map a GPUI [`gpui::ImageFormat`] to its canonical file extension, preserving GIF animations.
fn gpui_image_format_ext(fmt: gpui::ImageFormat) -> &'static str {
    match fmt {
        gpui::ImageFormat::Gif => "gif",
        gpui::ImageFormat::Jpeg => "jpg",
        gpui::ImageFormat::Webp => "webp",
        gpui::ImageFormat::Bmp => "bmp",
        _ => "png",
    }
}

/// Persist raw image bytes from a native GPUI `ClipboardEntry::Image` (including animated GIFs)
/// to a private `0600` temp file off the UI thread and queue it only if `session_gen` still matches.
pub fn paste_clipboard_image_bytes(bytes: Vec<u8>, ext: &'static str, cx: &mut App) -> bool {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked || bytes.is_empty() {
        return false;
    }
    let guard = reg.session_guard(cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let written = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                crate::runtime::write_private_paste_image(&bytes, ext)
            })
            .await
            .ok()
            .flatten()
        })
        .await
        .ok()
        .flatten();
        let Some(path) = written else {
            return;
        };
        let path_str = path.to_string_lossy().into_owned();
        cx.update(|cx| {
            let s = reg.session.read(cx);
            if !guard.is_valid(s) || s.app_locked {
                cleanup_paste_temp_files_bg(vec![path]);
                return;
            }
            queue_pending_files(vec![path_str], cx);
        });
    })
    .detach();
    true
}

pub fn paste_clipboard_media(cx: &mut App) -> bool {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return false;
    }
    // Prefer native GPUI clipboard (`wl_data_device` on Wayland, NSPasteboard, Win32 clipboard)
    // first so animated GIFs stay intact and Wayland works without `wl-clipboard`.
    if let Some(cb) = cx.read_from_clipboard() {
        for entry in cb.entries() {
            if let gpui::ClipboardEntry::Image(img) = entry
                && !img.bytes.is_empty()
            {
                let ext = gpui_image_format_ext(img.format);
                return paste_clipboard_image_bytes(img.bytes.clone(), ext, cx);
            }
        }
    }
    let guard = reg.session_guard(cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let Ok(Some(paths)) = spawn_bg(read_clipboard_media_async()).await else {
            return;
        };
        if paths.is_empty() {
            return;
        }
        cx.update(|cx| {
            let s = reg.session.read(cx);
            if !guard.is_valid(s) || s.app_locked {
                let temps: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
                cleanup_paste_temp_files_bg(temps);
                return;
            }
            queue_pending_files(paths, cx);
        });
    })
    .detach();
    true
}

pub fn send_files_now(paths: Vec<String>, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || paths.is_empty() {
        return;
    }
    let Some(tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };
    if !ensure_can_send_in_thread(&reg, &tid, cx) {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        for path in paths {
            let valid = cx.update(|cx| guard.is_valid(reg.session.read(cx)));
            if !valid {
                return;
            }
            let engine = Arc::clone(&reg.engine);
            let tid_bg = tid.clone();
            let path_bg = path.clone();
            let res =
                spawn_bg(async move { engine.media().send_file(&tid_bg, &path_bg).await }).await;
            let to_cleanup = cx.update(|cx| {
                reg.composer.update(cx, |c, _| {
                    c.take_unreferenced_paste_temps(&[PathBuf::from(&path)])
                })
            });
            cleanup_paste_temp_files_bg(to_cleanup);
            match res {
                Ok(Ok(_cli_id)) => {
                    cx.update(|cx| {
                        if guard.is_valid(reg.session.read(cx))
                            && reg.conversation.read(cx).active.as_deref() == Some(tid.as_str())
                        {
                            crate::actions::chat::reload_chat_keep_scroll(tid.clone(), cx);
                            reg.chat.update(cx, |_, cx| {
                                cx.emit(AppEvent::ScrollChatBottom);
                            });
                        }
                    });
                }
                Ok(Err(err)) => {
                    let lang = lang_of(&reg, cx);
                    let name = Path::new(&path)
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| path.clone());
                    let msg = format_upload_error(&err, lang, &name);
                    toast_async_if_guard(&reg, &guard, msg, true, cx);
                }
                Err(err) => toast_async_if_guard(&reg, &guard, err.to_string(), true, cx),
            }
        }
        let _ = msg_url;
    })
    .detach();
}

pub fn set_reply_to(msg: Option<domain::Message>, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    reg.composer.update(cx, |c, cx| {
        c.reply_to = msg;
        if c.reply_to.is_some() {
            cx.emit(AppEvent::FocusComposer);
        }
        cx.notify();
    });
}
