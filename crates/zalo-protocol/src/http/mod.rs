//! HTTP API — URLs, signed parameters, and PC message envelope helpers.
//!
//! PC: `zpw_ver=690`, `zpw_type=23`, host `tt-*-wpa.chat.zalo.me`.
//! Chat send: `POST .../api/message/sms` body `params=<base64 AES-128-CBC(secretKey)>`
//! with JSON `{message, clientId, imei, ttl, toid}`; response `{"msgId":...}` encrypted with the same key.

pub mod client;
pub mod endpoints;

pub use client::*;
pub use endpoints::*;
