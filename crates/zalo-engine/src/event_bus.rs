//! Typed asynchronous event bus (`DomainEvent`) for `zalo-engine`.
//!
//! Replaces untyped `(String, serde_json::Value)` channels between core and UI state layers.

use std::sync::{Arc, Mutex};

use tokio::sync::mpsc;
use zalo_domain::events::DomainEvent;

/// Unbounded sender for typed domain events.
pub type EventTx = mpsc::UnboundedSender<DomainEvent>;
/// Unbounded receiver for typed domain events.
pub type EventRx = mpsc::UnboundedReceiver<DomainEvent>;

/// Instance-owned event channel connecting `zalo-engine` services to a single consumer (`take_events`).
#[derive(Debug)]
pub struct EventBus {
    tx: EventTx,
    rx: Mutex<Option<EventRx>>,
}

impl EventBus {
    /// Create a fresh [`EventBus`] with its own MPSC channel pair.
    pub fn new() -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        Self {
            tx,
            rx: Mutex::new(Some(rx)),
        }
    }

    /// Create an [`EventBus`] forwarding events into an existing external sender (used by headless/test harnesses).
    pub fn with_sender(tx: EventTx) -> Self {
        Self {
            tx,
            rx: Mutex::new(None),
        }
    }

    /// Emit one typed domain event (best-effort; silently ignores closed receivers).
    pub fn emit(&self, event: DomainEvent) {
        let _ = self.tx.send(event);
    }

    /// Clone the underlying sender for spawning background producers or RTC callbacks.
    pub fn sender(&self) -> EventTx {
        self.tx.clone()
    }

    /// Claim the single event receiver (returns `None` if already claimed or constructed via [`EventBus::with_sender`]).
    pub fn take_rx(&self) -> Option<EventRx> {
        self.rx.lock().ok()?.take()
    }
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}

/// Shared handle to an [`EventBus`].
pub type SharedEventBus = Arc<EventBus>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_bus_delivers_typed_domain_events_and_claims_rx_once() {
        let bus = EventBus::new();
        let mut rx = bus.take_rx().expect("first take_rx succeeds");
        assert!(bus.take_rx().is_none(), "second take_rx must return None");
        bus.emit(DomainEvent::SessionExpired);
        assert_eq!(rx.try_recv().ok(), Some(DomainEvent::SessionExpired));
    }
}
