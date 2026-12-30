//! Messaging service composition (`threads`, `history`, `send`, `receipts`, `reactions`, `moderation`, `pins`, `search`, `rich`).

pub mod cache;
pub mod helpers;
pub mod history;
pub mod moderation;
pub mod moderation_pin;
pub mod moderation_thread;
pub mod pins;
pub mod reactions;
pub mod receipts;
pub mod rich;
pub mod search;
pub mod send;
pub mod send_forward;
pub mod threads;
pub mod threads_enrich;
pub mod threads_fetch;
pub mod threads_merge;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_api;
#[cfg(test)]
mod tests_cloud;
#[cfg(test)]
mod tests_m2a;
#[cfg(test)]
mod tests_rich;
#[cfg(test)]
mod tests_threads;

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use zalo_domain::events::DomainEvent;
use zalo_domain::model::PhotoGroupMeta;
use zalo_domain::model::conversation::{PinnedItem, Thread, ThreadInteractionStat};
use zalo_domain::model::media::LinkMeta;
use zalo_domain::model::message::{
    Attachment, ChatSearchFilter, HiddenMsgItem, MentionSpan, Message, MsgStatusEntry, RichMessage,
    RtfStyleSpan, SearchHit, SendQuote,
};
use zalo_domain::model::social::NotificationItem;

use crate::context::EngineContext;

/// Typed request to pin a message inside a 1-on-1 or group conversation.
#[derive(Clone, Debug, Default)]
pub struct PinMessageInput<'a> {
    pub thread_id: &'a str,
    pub msg_id: &'a str,
    pub cli_msg_id: &'a str,
    pub sender_uid: &'a str,
    pub sender_name: &'a str,
    pub text: &'a str,
    pub msg_type: &'a str,
}

/// Instance-owned messaging domain service backed by [`EngineContext`].
#[derive(Clone)]
pub struct MessagingService<'a> {
    pub(crate) ctx: &'a EngineContext,
}

impl<'a> MessagingService<'a> {
    pub(crate) fn new(ctx: &'a EngineContext) -> Self {
        Self { ctx }
    }

    pub fn is_group(&self, thread_id: &str) -> bool {
        self.ctx.is_group(thread_id)
    }

    pub fn threads_local_instant(&self) -> Vec<Thread> {
        threads::threads_local_instant(self.ctx)
    }

    pub async fn threads_local_instant_async(&self) -> Vec<Thread> {
        threads::threads_local_instant_async(self.ctx).await
    }

    pub async fn threads(&self) -> Result<Vec<Thread>, String> {
        threads::threads(self.ctx).await
    }

    pub async fn resolve_cloud_id_fast(&self) -> Result<Option<String>, String> {
        threads::resolve_cloud_id_fast(self.ctx).await
    }

    pub async fn resolve_cloud_id_for_open(&self) -> Result<String, String> {
        threads::resolve_cloud_id_for_open(self.ctx).await
    }

    pub fn thread_name_from_db(&self, tid: &str) -> Option<String> {
        threads::thread_name_from_db(self.ctx, tid)
    }

    pub fn is_thread_muted_in_db(&self, tid: &str) -> bool {
        threads::is_thread_muted_in_db(self.ctx, tid)
    }

    pub fn history_instant(&self, tid: &str) -> Result<Vec<Message>, String> {
        history::history_instant(self.ctx, tid)
    }

    pub fn history_local_fresh(&self, tid: &str) -> Result<Vec<Message>, String> {
        history::history_local_fresh(self.ctx, tid)
    }

    pub async fn history_local_fresh_async(&self, tid: &str) -> Result<Vec<Message>, String> {
        history::history_local_fresh_async(self.ctx, tid).await
    }

    pub async fn sync_history_remote(&self, tid: &str) -> Result<Option<Vec<Message>>, String> {
        history::sync_history_remote_and_load(self.ctx, tid).await
    }

    pub async fn history(&self, tid: &str) -> Result<Vec<Message>, String> {
        history::history(self.ctx, tid).await
    }

    pub async fn history_before(&self, tid: &str, before_ts: i64) -> Result<Vec<Message>, String> {
        history::history_before(self.ctx, tid, before_ts).await
    }

    pub async fn history_newer(&self, tid: &str, after_ts: i64) -> Result<Vec<Message>, String> {
        history::history_newer(self.ctx, tid, after_ts).await
    }

    pub async fn history_around(
        &self,
        tid: &str,
        target_ts: i64,
        before: usize,
        after: usize,
    ) -> Result<(Vec<Message>, bool, bool), String> {
        history::history_around(self.ctx, tid, target_ts, before, after).await
    }

    pub fn prewarm_older(&self, tid: String, before_ts: i64) {
        history::prewarm_older(self.ctx, tid, before_ts);
    }

    pub fn prewarm_top_threads(&self, tids: Vec<String>) {
        history::prewarm_top_threads(self.ctx, tids);
    }

    pub fn latest_msg_id(&self, thread_id: &str) -> Option<String> {
        history::latest_msg_id(self.ctx, thread_id)
    }

    pub fn invalidate_thread_cache(&self, tid: &str) {
        self.ctx.msg_caches.invalidate_thread_msg_cache(tid);
    }

    pub fn update_thread_cache(&self, tid: &str, msgs: &[Message]) {
        self.ctx.msg_caches.update_thread_msg_cache(tid, msgs);
    }

    pub fn invalidate_all_caches(&self) {
        self.ctx.msg_caches.invalidate_all_msg_caches();
    }

    pub async fn send_text(&self, tid: &str, text: &str) -> Result<(String, String), String> {
        send::send_text(self.ctx, tid, text).await
    }

    pub async fn send_text_quote(
        &self,
        tid: &str,
        text: &str,
        quote: &SendQuote,
    ) -> Result<(String, String), String> {
        send::send_text_quote(self.ctx, tid, text, quote).await
    }

    pub async fn send_text_styled(
        &self,
        tid: &str,
        text: &str,
        quote: Option<&SendQuote>,
        mentions: Option<&[MentionSpan]>,
        styles: &[RtfStyleSpan],
    ) -> Result<(String, String), String> {
        send::send_text_styled(self.ctx, tid, text, quote, mentions, styles).await
    }

    pub async fn send_text_styled_ack(
        &self,
        tid: &str,
        text: &str,
        quote: Option<&SendQuote>,
        mentions: Option<&[MentionSpan]>,
        styles: &[RtfStyleSpan],
    ) -> Result<zalo_domain::model::SentMessageAck, String> {
        send::send_text_styled_ack(self.ctx, tid, text, quote, mentions, styles).await
    }

    pub async fn send_contact_card(
        &self,
        tid: &str,
        target_uid: &str,
        include_phone: bool,
    ) -> Result<(String, String), String> {
        send::send_contact_card(self.ctx, tid, target_uid, include_phone).await
    }

    pub async fn extract_received_folder(
        &self,
        fdata_or_zip: &str,
        dest_dir: &std::path::Path,
    ) -> Result<Vec<std::path::PathBuf>, String> {
        send_forward::extract_received_folder(self.ctx, fdata_or_zip, dest_dir).await
    }

    pub fn extract_folder_zip_bytes(
        &self,
        zip_bytes: &[u8],
        dest_dir: &std::path::Path,
    ) -> Result<Vec<std::path::PathBuf>, String> {
        send_forward::extract_folder_zip_bytes(zip_bytes, dest_dir)
    }

    pub async fn typing(&self, tid: &str, hide_typing: bool) {
        let _ = send::typing_start(self.ctx, tid, hide_typing).await;
    }

    pub async fn typing_stop(&self, tid: &str, hide_typing: bool) {
        let _ = send::typing_stop(self.ctx, tid, hide_typing).await;
    }

    pub async fn mark_seen(
        &self,
        tid: &str,
        hide_delivered: bool,
        hide_seen: bool,
    ) -> Result<(), String> {
        receipts::mark_seen(self.ctx, tid, &[], hide_delivered, hide_seen).await
    }

    pub async fn mark_all_threads_read(
        &self,
        thread_ids: &[String],
        hide_delivered: bool,
        hide_seen: bool,
    ) -> Result<usize, String> {
        receipts::mark_all_threads_read(self.ctx, thread_ids, hide_delivered, hide_seen).await
    }

    pub async fn mark_delivered_bg(&self, tid: &str, hide_delivered: bool) {
        receipts::mark_delivered_bg(self.ctx, tid, hide_delivered).await;
    }

    pub fn clear_unread_local(&self, tid: &str) {
        receipts::clear_unread_local(self.ctx, tid);
    }

    pub fn get_msg_status_cached(&self, tid: &str) -> Vec<MsgStatusEntry> {
        receipts::get_msg_status_cached(self.ctx, tid)
    }

    pub async fn get_msg_status(
        &self,
        tid: &str,
        member_ids: &[String],
    ) -> Result<Vec<MsgStatusEntry>, String> {
        receipts::get_msg_status(self.ctx, tid, member_ids).await
    }

    pub async fn get_last_seen_bulk(
        &self,
        oneone: &[String],
        group: &[String],
    ) -> Result<HashMap<String, String>, String> {
        receipts::get_last_seen_bulk(self.ctx, oneone, group).await
    }

    pub async fn react(&self, tid: &str, mid: &str, cid: &str, emoji: &str) -> Result<(), String> {
        reactions::react(self.ctx, tid, mid, cid, emoji).await
    }

    pub fn star(&self, tid: &str, ts: i64, text: &str) -> Result<(), String> {
        reactions::toggle_star(self.ctx, tid, ts, text).map(|_| ())
    }

    pub async fn recall(&self, tid: &str, mid: &str, cid: &str) -> Result<(), String> {
        moderation::recall(self.ctx, tid, mid, cid).await
    }

    pub async fn delete_for_me(
        &self,
        tid: &str,
        mid: &str,
        cid: &str,
        owner_uid: &str,
    ) -> Result<(), String> {
        moderation::delete_for_me(self.ctx, tid, mid, cid, owner_uid).await
    }

    pub async fn forward_many(
        &self,
        from: &str,
        targets: &[String],
        message: &Message,
    ) -> Result<(), String> {
        send::forward_many(self.ctx, from, targets, message).await
    }

    pub async fn save_media_to_cloud(
        &self,
        cloud_id: &str,
        url: &str,
        filename: &str,
    ) -> Result<(), String> {
        send::save_media_to_cloud(self.ctx, cloud_id, url, filename).await
    }

    pub async fn pinned(&self, tid: &str) -> Vec<PinnedItem> {
        pins::get_pinned(self.ctx, tid).await
    }

    pub async fn pin(&self, input: PinMessageInput<'_>) -> Result<(), String> {
        pins::pin_message(
            self.ctx,
            pins::PinRequest {
                thread_id: input.thread_id,
                msg_id: input.msg_id,
                cli_msg_id: input.cli_msg_id,
                sender_uid: input.sender_uid,
                sender_name: input.sender_name,
                title: input.text,
                msg_type: input.msg_type,
                emoji: "",
                topic_type: 2,
                src: 1,
            },
        )
        .await
    }

    pub async fn unpin(&self, tid: &str, topic_id: &str) -> Result<(), String> {
        pins::unpin_message(self.ctx, tid, topic_id, 2).await
    }

    pub fn set_message_hidden(
        &self,
        tid: &str,
        msg_id: &str,
        cli_id: &str,
        ts: i64,
        hidden: bool,
    ) -> Result<(), String> {
        moderation::set_message_hidden(self.ctx, tid, msg_id, cli_id, ts, hidden)
    }

    pub fn set_message_trashed(
        &self,
        tid: &str,
        msg_id: &str,
        cli_id: &str,
        ts: i64,
        trashed: bool,
    ) -> Result<(), String> {
        moderation::set_message_trashed(self.ctx, tid, msg_id, cli_id, ts, trashed)
    }

    pub fn purge_trashed_messages(&self) -> Result<usize, String> {
        moderation::purge_trashed_messages(self.ctx)
    }

    pub fn purge_single_trashed_message(
        &self,
        tid: &str,
        msg_id: &str,
        cli_id: &str,
    ) -> Result<bool, String> {
        moderation::purge_single_trashed_message(self.ctx, tid, msg_id, cli_id)
    }

    pub fn get_thread_draft(
        &self,
        tid: &str,
    ) -> Result<Option<zalo_storage::ThreadDraftRow>, String> {
        self.ctx.db.get_thread_draft(tid).map_err(|e| e.to_string())
    }

    pub fn upsert_thread_draft(
        &self,
        tid: &str,
        draft_text: &str,
        fmt_json: &str,
        quote_json: &str,
        updated_at: i64,
    ) -> Result<(), String> {
        self.ctx
            .db
            .upsert_thread_draft(tid, draft_text, fmt_json, quote_json, updated_at)
            .map_err(|e| e.to_string())
    }

    pub fn delete_thread_draft(&self, tid: &str) -> Result<(), String> {
        self.ctx
            .db
            .delete_thread_draft(tid)
            .map_err(|e| e.to_string())
    }

    pub fn get_saved_album(
        &self,
        album_key: &str,
    ) -> Result<Option<zalo_storage::SavedAlbumRow>, String> {
        self.ctx
            .db
            .get_saved_album(album_key)
            .map_err(|e| e.to_string())
    }

    pub fn upsert_saved_album(
        &self,
        album_key: &str,
        saved_dir: &str,
        saved_at: i64,
    ) -> Result<(), String> {
        self.ctx
            .db
            .upsert_saved_album(album_key, saved_dir, saved_at)
            .map_err(|e| e.to_string())
    }

    pub fn list_saved_albums(&self) -> Result<Vec<zalo_storage::SavedAlbumRow>, String> {
        self.ctx.db.list_saved_albums().map_err(|e| e.to_string())
    }

    pub fn hidden_or_trashed_messages(&self, limit: usize) -> Vec<HiddenMsgItem> {
        moderation::hidden_or_trashed_messages(self.ctx, limit)
    }

    pub fn recalled_messages_page(
        &self,
        before_ts: Option<i64>,
        limit: usize,
    ) -> (Vec<HiddenMsgItem>, usize) {
        moderation::recalled_messages_page(self.ctx, before_ts, limit)
    }

    pub fn thread_interaction_stats(&self) -> HashMap<String, ThreadInteractionStat> {
        moderation::thread_interaction_stats(self.ctx)
    }

    pub fn recent_activity_events(&self, my_name: &str, limit: usize) -> Vec<NotificationItem> {
        moderation::recent_activity_events(self.ctx, my_name, limit)
    }

    pub fn rich_cache_dir(&self) -> std::path::PathBuf {
        rich::rich_cache_dir(self.ctx)
    }

    pub async fn fetch_zinstant_payload(&self, url: &str) -> Result<String, String> {
        rich::fetch_zinstant_payload_ctx(self.ctx, url).await
    }

    pub async fn parse_link_preview(&self, url: &str) -> Result<LinkMeta, String> {
        rich::parse_link_preview(self.ctx, url).await
    }

    pub async fn hydrate_rich(&self, rich_msg: &RichMessage) -> Result<RichMessage, String> {
        rich::hydrate_rich(self.ctx, rich_msg).await
    }

    pub fn oa_action_key(&self, msg_id: &str, action: &str, payload: &str) -> String {
        rich::oa_action_key(msg_id, action, payload)
    }

    pub fn is_oa_action_consumed(&self, msg_id: &str, action: &str, payload: &str) -> bool {
        let key = rich::oa_action_key(msg_id, action, payload);
        self.ctx.db.is_oa_action_consumed(&key)
    }

    pub async fn execute_oa_action(
        &self,
        thread_id: &str,
        msg_id: &str,
        action: &str,
        payload: &str,
    ) -> Result<String, String> {
        rich::execute_oa_action(self.ctx, thread_id, msg_id, action, payload).await
    }

    pub async fn conv(&self, tid: &str, kind: &str, on: bool) -> Result<(), String> {
        moderation::conv(self.ctx, tid, kind, on).await
    }

    pub async fn set_hidden_verified(
        &self,
        tid: &str,
        hidden: bool,
        pin: Option<&str>,
    ) -> Result<(), String> {
        moderation::set_hidden_verified(self.ctx, tid, hidden, pin).await
    }

    pub async fn set_hidden_chat_pin(&self, pin: &str) -> Result<(), String> {
        moderation::set_hidden_chat_pin(self.ctx, pin).await
    }

    pub async fn set_mute_duration(
        &self,
        tid: &str,
        mute: bool,
        duration_sec: i64,
    ) -> Result<(), String> {
        moderation::set_mute(
            self.ctx,
            tid,
            if mute { 1 } else { 3 },
            if mute { duration_sec } else { -1 },
        )
        .await
    }

    pub fn set_thread_pin(&self, tid: &str, pin: Option<&str>) -> Result<(), String> {
        moderation::set_thread_pin(self.ctx, tid, pin)
    }

    pub fn set_thread_pin_verified(
        &self,
        tid: &str,
        current_pin: &str,
        new_pin: Option<&str>,
    ) -> Result<(), String> {
        moderation::set_thread_pin_verified(self.ctx, tid, current_pin, new_pin)
    }

    pub fn verify_thread_pin(&self, tid: &str, pin: &str) -> bool {
        moderation::verify_thread_pin(self.ctx, tid, pin)
    }

    pub async fn verify_thread_pin_async(&self, tid: String, pin: String) -> bool {
        moderation::verify_thread_pin_async(self.ctx, tid, pin).await
    }

    pub async fn get_auto_delete_ttl(&self) -> Result<HashMap<String, i64>, String> {
        moderation::get_auto_delete_convers(self.ctx).await
    }

    pub async fn thread_auto_delete_ttl(&self, tid: &str) -> i64 {
        self.get_auto_delete_ttl()
            .await
            .ok()
            .and_then(|m| m.get(tid).copied())
            .unwrap_or(0)
    }

    pub async fn set_auto_delete_ttl(&self, tid: &str, ttl_ms: i64) -> Result<(), String> {
        moderation::update_auto_delete_convers(self.ctx, tid, ttl_ms).await
    }

    pub async fn delete_conversation(&self, tid: &str) -> Result<(), String> {
        moderation::delete_conversation(self.ctx, tid).await
    }

    pub async fn delete_conversation_after_leave(&self, gid: &str) -> Result<(), String> {
        moderation::delete_conversation_after_leave(self.ctx, gid).await
    }

    pub async fn set_alias(&self, uid: &str, alias: &str) -> Result<(), String> {
        moderation::set_alias(self.ctx, uid, alias).await
    }

    pub async fn search_messages(
        &self,
        tid: Option<&str>,
        query: &str,
        limit: usize,
    ) -> Vec<SearchHit> {
        search::search_messages(self.ctx, tid, query, limit).await
    }

    pub async fn search_messages_filtered(
        &self,
        tid: &str,
        query: &str,
        filter: &ChatSearchFilter,
        limit: usize,
    ) -> Result<Vec<SearchHit>, String> {
        search::search_messages_filtered(self.ctx, tid, query, filter, limit).await
    }

    pub async fn list_thread_senders(&self, tid: &str) -> Vec<(String, String)> {
        search::list_thread_senders(self.ctx, tid).await
    }

    pub fn search_messages_global(&self, query: &str, limit: usize) -> Vec<(String, Message)> {
        search::search_messages_global(self.ctx, query, limit)
    }

    pub fn filter_messages_global(
        &self,
        mode: &str,
        own_uid: &str,
        own_name: &str,
        limit: usize,
    ) -> Vec<(String, Message)> {
        search::filter_messages_global(self.ctx, mode, own_uid, own_name, limit)
    }

    pub fn recent_emojis(&self) -> Vec<String> {
        self.ctx
            .msg_caches
            .recent_emoji_cache
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn set_recent_emojis(&self, emojis: Vec<String>) {
        if let Ok(mut g) = self.ctx.msg_caches.recent_emoji_cache.lock() {
            *g = Some(emojis);
        }
    }

    pub fn preview_text(&self, msg: &Message) -> String {
        crate::wire_mappers::message::preview_text(msg)
    }

    pub fn format_msg_preview(&self, is_group: bool, msg: &Message) -> String {
        crate::wire_mappers::message::format_msg_preview(is_group, msg)
    }

    pub fn message_from_event(&self, ev: &DomainEvent) -> Option<Message> {
        crate::wire_mappers::message::message_from_event(ev)
    }

    pub fn photo_group_meta(&self, raw: &str) -> Option<PhotoGroupMeta> {
        crate::wire_mappers::message_content::photo_group_meta(raw)
    }

    pub fn photo_caption_of(&self, msg: &Message) -> String {
        crate::wire_mappers::message_content::photo_caption_of(msg)
    }

    pub fn is_groupable_photo(&self, msg: &Message) -> bool {
        crate::wire_mappers::message_content::is_groupable_photo(msg)
    }

    pub fn sticker_url_hint(&self, att: &Attachment) -> Option<String> {
        crate::wire_mappers::message_content::sticker_url_hint(att)
    }
}

pub fn preview_text_of(msg: &Message) -> String {
    crate::wire_mappers::message::preview_text(msg)
}

pub fn sort_threads(list: &mut [Thread]) {
    crate::wire_mappers::thread::sort_threads(list);
}

pub fn photo_group_meta_of(raw: &str) -> Option<PhotoGroupMeta> {
    crate::wire_mappers::message_content::photo_group_meta(raw)
}

pub fn photo_caption_of_msg(msg: &Message) -> String {
    crate::wire_mappers::message_content::photo_caption_of(msg)
}

pub fn is_groupable_photo_msg(msg: &Message) -> bool {
    crate::wire_mappers::message_content::is_groupable_photo(msg)
}

pub fn parse_poll_from_message(
    msg: &Message,
) -> Option<zalo_domain::model::productivity::PollInfo> {
    if !msg.kind.to_lowercase().contains("poll") {
        return None;
    }
    let t = msg.raw.trim_start();
    if !t.starts_with('{') {
        return None;
    }
    let v = serde_json::from_str::<serde_json::Value>(&msg.raw).ok()?;
    crate::wire_mappers::poll::parse_poll_value(&v)
}

pub(crate) fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
