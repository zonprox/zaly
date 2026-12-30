//! Realtime WebSocket: binary frame decoder (`codec`) and connection loop (`connection`).
//!
//! Frame: 4-byte prefix + JSON `{key, encrypt, data}`.
//! `key` is sent only once per connection -> `WsCodec` retains it for subsequent frames.
//! encrypt: 0 = JSON, 1 = base64 + zlib/gzip, 2 = AES-GCM(IV16+AAD16) + inflate,
//! 3 = AES-GCM without inflate.

pub mod codec;
pub mod connection;

pub use codec::*;
pub use connection::*;
