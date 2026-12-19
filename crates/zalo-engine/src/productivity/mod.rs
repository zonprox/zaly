//! Productivity domain service: polls, reminders, todos, and conversation labels.

pub mod labels;
pub mod polls;
pub mod reminders;
pub mod todos;

#[cfg(test)]
mod tests;

use std::time::{SystemTime, UNIX_EPOCH};

use zalo_domain::model::conversation::{ConvLabel, LabelState};
use zalo_domain::model::productivity::{PollEvent, PollHistoryEntry, PollInfo, Reminder, TodoItem};

use crate::context::EngineContext;
pub use polls::CreatePollRequest;

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Instance-owned productivity service (`polls`, `reminders`, `todos`, and `labels`).
#[derive(Clone)]
pub struct ProductivityService<'a> {
    pub(crate) ctx: &'a EngineContext,
}

impl<'a> ProductivityService<'a> {
    pub(crate) fn new(ctx: &'a EngineContext) -> Self {
        Self { ctx }
    }

    pub async fn poll_create(&self, req: CreatePollRequest) -> Result<PollInfo, String> {
        polls::create(self.ctx, req).await
    }

    pub async fn poll_detail(&self, poll_id: i64) -> Result<PollInfo, String> {
        polls::detail(self.ctx, poll_id).await
    }

    pub async fn poll_vote(
        &self,
        poll_id: i64,
        option_ids: &[i64],
    ) -> Result<Option<PollInfo>, String> {
        polls::vote(self.ctx, poll_id, option_ids).await
    }

    pub async fn poll_add_option(
        &self,
        poll_id: i64,
        new_options: &[String],
        voted_ids: &[i64],
    ) -> Result<Option<PollInfo>, String> {
        polls::add_option(self.ctx, poll_id, new_options, voted_ids).await
    }

    pub async fn poll_lock(&self, poll_id: i64) -> Result<(), String> {
        polls::lock(self.ctx, poll_id).await
    }

    pub fn polls_for_thread(&self, tid: &str) -> Vec<PollHistoryEntry> {
        polls::for_thread(self.ctx, tid)
    }

    pub fn poll_events_for_thread(&self, tid: &str, poll_id: i64, limit: usize) -> Vec<PollEvent> {
        polls::events_for_thread(self.ctx, tid, poll_id, limit)
    }

    pub fn poll_apply_vote(&self, poll: &mut PollInfo, ids: &[i64]) {
        polls::apply_vote(poll, ids);
    }

    pub async fn reminders(&self, tid: &str) -> Vec<Reminder> {
        reminders::list(self.ctx, tid).await
    }

    pub async fn reminder_create(&self, tid: &str, title: &str) -> Result<(), String> {
        reminders::create(self.ctx, tid, title, 0, "⏰").await
    }

    pub async fn reminder_create_at(
        &self,
        tid: &str,
        title: &str,
        start_ms: i64,
        emoji: &str,
    ) -> Result<(), String> {
        reminders::create(self.ctx, tid, title, start_ms, emoji).await
    }

    pub async fn reminder_remove(&self, tid: &str, rid: &str) -> Result<(), String> {
        reminders::remove(self.ctx, tid, rid).await
    }

    pub async fn todo_list(&self) -> Result<Vec<TodoItem>, String> {
        todos::list(self.ctx).await
    }

    pub async fn todo_create(
        &self,
        content: &str,
        assignees: &[String],
        due_ms: i64,
        tid: Option<&str>,
    ) -> Result<(), String> {
        todos::create(self.ctx, content, assignees, due_ms, tid).await
    }

    pub async fn todo_set_done(&self, id: &str, done: bool) -> Result<(), String> {
        todos::set_done(self.ctx, id, done).await
    }

    pub async fn todo_delete(&self, id: &str) -> Result<(), String> {
        todos::delete(self.ctx, id).await
    }

    pub fn cached_labels(&self) -> LabelState {
        labels::cached(self.ctx)
    }

    pub async fn refresh_labels(&self) -> Result<LabelState, String> {
        labels::refresh(self.ctx).await
    }

    pub async fn toggle_thread_label(
        &self,
        tid: &str,
        is_group: bool,
        label_id: i64,
    ) -> Result<LabelState, String> {
        labels::toggle_thread_label(self.ctx, tid, is_group, label_id).await
    }

    pub async fn save_conversation_labels(
        &self,
        labels_list: Vec<ConvLabel>,
    ) -> Result<LabelState, String> {
        labels::save(self.ctx, labels_list).await
    }
}

pub fn poll_apply_vote(poll: &mut PollInfo, ids: &[i64]) {
    polls::apply_vote(poll, ids);
}
