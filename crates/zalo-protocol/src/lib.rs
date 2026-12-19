//! Layer-1 Zalo wire protocol, cryptography, QR auth, HTTP client, WebSocket, sync-v2, and VoIP transport primitives.

#![deny(unsafe_code)]

use std::sync::OnceLock;

pub mod auth;
pub mod context;
pub mod crypto;
pub mod error;
pub mod http;
pub mod proxy;
pub mod sync;
pub mod utils;
pub mod voip;
pub mod ws;

// Compatibility aliases for smooth migration from `zalo-core`.
pub use auth::{login, qr, webqr};
pub use http as api;
pub use voip as call;

pub use context::{Context, create_context};
pub use error::{Result, ZaloApiError};

/// Ensures the process-wide `rustls` crypto provider (`ring`) is installed exactly once.
///
/// Required before constructing `reqwest` (`rustls-no-provider`) or `tokio-tungstenite`
/// TLS clients so all TLS connections share a single audited provider without ambiguity.
pub fn ensure_tls_provider() {
    static INIT: OnceLock<()> = OnceLock::new();
    INIT.get_or_init(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}
