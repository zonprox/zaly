//! Diagnostic API probing and raw debug helpers (`--api-check` / `--api-watch`).

pub mod api_probe;

#[cfg(test)]
mod tests;

use serde_json::Value;

use crate::context::EngineContext;

/// Diagnostic service exposing live endpoint probing and debug payload inspection.
#[derive(Clone)]
pub struct DiagnosticsService<'a> {
    pub(crate) ctx: &'a EngineContext,
}

impl<'a> DiagnosticsService<'a> {
    pub(crate) fn new(ctx: &'a EngineContext) -> Self {
        Self { ctx }
    }

    pub async fn probe_all_apis(&self) -> Value {
        api_probe::probe_all_apis(self.ctx).await
    }

    pub async fn probe_hidden_hosts(&self) -> String {
        api_probe::probe_hidden_hosts(self.ctx).await
    }

    pub async fn debug_raw(
        &self,
        host_key: &str,
        path: &str,
        method: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        api_probe::debug_raw(self.ctx, host_key, path, method, payload).await
    }

    pub fn debug_decode(&self, data: &str) -> Result<Value, String> {
        api_probe::debug_decode(self.ctx, data)
    }

    pub fn last_ws_close(&self) -> Option<crate::context::WsCloseDiagnostic> {
        self.ctx.last_ws_close()
    }
}
