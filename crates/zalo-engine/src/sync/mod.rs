//! Synchronize message history from the linked mobile device (`transfer-sync-v2`).

pub mod decrypt;
pub mod manager;
pub mod persist;
pub mod pipeline;
pub mod pipeline_messages;
pub mod ws_controls;
pub mod ws_protocol;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_more;

use std::sync::Arc;

use zalo_domain::model::SyncProgress;

use crate::context::EngineContext;

/// Instance-owned transfer-sync service backed by [`EngineContext`].
#[derive(Clone)]
pub struct SyncService<'a> {
    pub(crate) ctx: &'a EngineContext,
}

impl<'a> SyncService<'a> {
    pub(crate) fn new(ctx: &'a EngineContext) -> Self {
        Self { ctx }
    }

    pub async fn start(&self) -> Result<SyncProgress, String> {
        ws_protocol::start(self.ctx).await
    }

    pub async fn start_full(&self) -> Result<SyncProgress, String> {
        ws_protocol::start_full(self.ctx).await
    }

    pub async fn start_with_temp_key(
        &self,
        temp_key: Option<String>,
    ) -> Result<SyncProgress, String> {
        ws_protocol::start_with_temp_key(self.ctx, temp_key).await
    }

    pub async fn start_with_options(
        &self,
        sync_type: i32,
        temp_key: Option<String>,
    ) -> Result<SyncProgress, String> {
        ws_protocol::start_with_options(self.ctx, sync_type, temp_key).await
    }

    pub async fn cancel(&self) -> Result<(), String> {
        ws_protocol::cancel(self.ctx).await
    }

    pub fn status(&self) -> Result<SyncProgress, String> {
        manager::status(&self.ctx.sync)
    }

    pub fn force_stop(&self) {
        ws_protocol::force_stop(self.ctx);
    }

    pub fn reset_state(&self) {
        ws_protocol::reset_state(self.ctx);
    }
}

pub(crate) fn spawn_initial_sync(
    ctx: Arc<EngineContext>,
    expected_uid: String,
    sync_type: i32,
    temp_key: Option<String>,
) {
    ws_protocol::spawn_initial_sync(ctx, expected_uid, sync_type, temp_key);
}

pub(crate) fn reset_state(ctx: &EngineContext) {
    ws_protocol::reset_state(ctx);
}

pub(crate) fn handle_ws_event(ctx: &EngineContext, v: &serde_json::Value) {
    ws_protocol::handle_ws_event(ctx, v);
}
