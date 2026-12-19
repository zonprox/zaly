//! Realtime WebSocket listener, queue auto-pagination, and typed event dispatcher.

pub mod dispatcher;
mod dispatcher_messages;
pub mod queue;
pub mod runner;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_more;

use std::sync::Arc;

use crate::context::EngineContext;

/// Instance-owned realtime WebSocket service backed by [`EngineContext`].
#[derive(Clone)]
pub struct RealtimeService {
    ctx: Arc<EngineContext>,
}

impl RealtimeService {
    pub(crate) fn new(ctx: Arc<EngineContext>) -> Self {
        Self { ctx }
    }

    pub fn start(&self) {
        runner::start(self.ctx.clone());
    }

    pub fn stop(&self) {
        self.ctx.stop_live();
    }
}

pub(crate) fn start(ctx: Arc<EngineContext>) {
    runner::start(ctx);
}
