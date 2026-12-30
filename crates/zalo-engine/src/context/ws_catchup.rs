//! Outgoing WebSocket command dispatch and debounced old-message / old-reaction catch-up requests.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::{EngineContext, WsOutTx};

/// Typed outcome for WS old-message / old-reaction catch-up requests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OldRequestOutcome {
    pub sent: bool,
    pub debounced: bool,
    pub cmd: u16,
    pub reason: Option<String>,
}

/// Typed outcome for OA old-message catch-up requests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OaOldRequestOutcome {
    pub sent: u32,
}

/// WebSocket command ID for fetching missed/offline 1-on-1 vs group reactions.
pub const fn old_reaction_cmd(is_group: bool) -> u16 {
    if is_group { 611 } else { 610 }
}

/// WebSocket command ID for fetching missed/offline 1-on-1 vs group messages.
pub const fn old_message_cmd(is_group: bool) -> u16 {
    if is_group { 511 } else { 510 }
}

impl EngineContext {
    pub fn set_ws_out(&self, tx: WsOutTx) {
        if let Ok(mut slot) = Self::lock(&self.ws_out) {
            *slot = Some(tx);
        }
    }

    pub fn clear_ws_out(&self) {
        if let Ok(mut slot) = Self::lock(&self.ws_out) {
            *slot = None;
        }
    }

    pub fn ws_send(&self, cmd: u16, sub: u8, body: &str) -> Result<(), String> {
        let tx = {
            let slot = Self::lock(&self.ws_out)?;
            slot.clone()
        };
        let tx =
            tx.ok_or_else(|| "Realtime connection is not ready; try again shortly".to_string())?;
        tx.send((cmd, sub, body.to_string()))
            .map_err(|_| "Realtime WebSocket channel is closed".to_string())
    }

    pub fn request_old_reactions(&self, thread_id: &str) -> Result<OldRequestOutcome, String> {
        let is_group = self.is_group(thread_id);
        self.request_old_reactions_with_cooldown(is_group, Duration::from_secs(20))
    }

    pub fn request_old_reactions_with_cooldown(
        &self,
        is_group: bool,
        min_interval: Duration,
    ) -> Result<OldRequestOutcome, String> {
        let cmd = old_reaction_cmd(is_group);
        if !min_interval.is_zero()
            && let Ok(m) = Self::lock(&self.old_react_req_last)
            && m.get(&cmd).is_some_and(|t| t.elapsed() < min_interval)
        {
            return Ok(OldRequestOutcome {
                sent: false,
                debounced: true,
                cmd,
                reason: None,
            });
        }
        let tx = {
            let slot = Self::lock(&self.ws_out)?;
            slot.clone()
        };
        let Some(tx) = tx else {
            return Ok(OldRequestOutcome {
                sent: false,
                debounced: false,
                cmd,
                reason: None,
            });
        };
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let req_id = format!("old_react_{cmd}_{now_ms}");
        let body = serde_json::json!({
            "first": true,
            "reqId": req_id,
            "lastId": "0",
            "preIds": [],
        })
        .to_string();
        let sub = self.ws_queue_sub_or(cmd, 1);
        match tx.send((cmd, sub, body)) {
            Ok(()) => {
                if let Ok(mut m) = Self::lock(&self.old_react_req_last) {
                    m.insert(cmd, Instant::now());
                }
                Ok(OldRequestOutcome {
                    sent: true,
                    debounced: false,
                    cmd,
                    reason: None,
                })
            }
            Err(_) => Ok(OldRequestOutcome {
                sent: false,
                debounced: false,
                cmd,
                reason: Some("WebSocket channel closed".into()),
            }),
        }
    }

    pub fn request_old_messages(&self, is_group: bool) -> Result<OldRequestOutcome, String> {
        self.request_old_messages_with_cooldown(is_group, Duration::from_secs(20))
    }

    pub fn request_old_messages_with_cooldown(
        &self,
        is_group: bool,
        min_interval: Duration,
    ) -> Result<OldRequestOutcome, String> {
        let cmd = old_message_cmd(is_group);
        if !min_interval.is_zero()
            && let Ok(m) = Self::lock(&self.old_msg_req_last)
            && m.get(&cmd).is_some_and(|t| t.elapsed() < min_interval)
        {
            return Ok(OldRequestOutcome {
                sent: false,
                debounced: true,
                cmd,
                reason: None,
            });
        }
        let tx = {
            let slot = Self::lock(&self.ws_out)?;
            slot.clone()
        };
        let Some(tx) = tx else {
            return Ok(OldRequestOutcome {
                sent: false,
                debounced: false,
                cmd,
                reason: None,
            });
        };
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let req_id = format!("old_{cmd}_{now_ms}");
        let body = serde_json::json!({
            "first": true,
            "reqId": req_id,
            "lastId": "0",
            "preIds": [],
        })
        .to_string();
        let sub = self.ws_queue_sub_or(cmd, 1);
        match tx.send((cmd, sub, body)) {
            Ok(()) => {
                if let Ok(mut m) = Self::lock(&self.old_msg_req_last) {
                    m.insert(cmd, Instant::now());
                }
                Ok(OldRequestOutcome {
                    sent: true,
                    debounced: false,
                    cmd,
                    reason: None,
                })
            }
            Err(_) => Ok(OldRequestOutcome {
                sent: false,
                debounced: false,
                cmd,
                reason: Some("WebSocket channel closed".into()),
            }),
        }
    }

    pub fn set_oa_ws_queues(&self, queues: Vec<(u16, u8)>) {
        if let Ok(mut q) = Self::lock(&self.oa_ws_queues) {
            *q = queues;
        }
    }

    pub fn set_ws_queue_subs(&self, subs: Vec<(u16, u8)>) {
        if let Ok(mut map) = Self::lock(&self.ws_queue_subs) {
            map.clear();
            for (cmd, sub) in subs {
                map.insert(cmd, sub);
            }
        }
    }

    pub fn ws_queue_sub_or(&self, cmd: u16, fallback: u8) -> u8 {
        self.ws_queue_subs
            .lock()
            .ok()
            .and_then(|map| map.get(&cmd).copied())
            .unwrap_or(fallback)
    }

    pub fn request_old_oa_messages(&self) -> Result<OaOldRequestOutcome, String> {
        let tx = {
            let slot = Self::lock(&self.ws_out)?;
            slot.clone()
        };
        let Some(tx) = tx else {
            return Ok(OaOldRequestOutcome { sent: 0 });
        };
        let queues: Vec<(u16, u8)> = self
            .oa_ws_queues
            .lock()
            .map(|q| q.clone())
            .unwrap_or_default();
        let queues = if queues.is_empty() {
            vec![(513, 0), (516, 0), (518, 0)]
        } else {
            queues
        };
        let min_interval = Duration::from_secs(20);
        let mut sent = 0u32;
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        for (cmd, sub) in queues {
            if let Ok(m) = Self::lock(&self.old_msg_req_last)
                && m.get(&cmd).is_some_and(|t| t.elapsed() < min_interval)
            {
                continue;
            }
            let req_id = format!("old_oa_{cmd}_{now_ms}");
            let body = serde_json::json!({
                "first": true,
                "reqId": req_id,
                "lastId": "0",
                "preIds": [],
            })
            .to_string();
            if tx.send((cmd, sub, body)).is_ok() {
                if let Ok(mut m) = Self::lock(&self.old_msg_req_last) {
                    m.insert(cmd, Instant::now());
                }
                sent += 1;
            }
        }
        Ok(OaOldRequestOutcome { sent })
    }
}
