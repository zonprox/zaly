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

pub use context::{Context, create_context};
pub use error::{Result, ZaloApiError};

/// Ensures the process-wide `rustls` crypto provider (`aws-lc-rs`, post-quantum enabled)
/// is installed exactly once.
///
/// Required before constructing `reqwest` (`rustls-no-provider`) or `tokio-tungstenite`
/// TLS clients so all TLS connections share a single audited provider without ambiguity.
pub fn ensure_tls_provider() {
    static INIT: OnceLock<()> = OnceLock::new();
    INIT.get_or_init(|| {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    });
}
