//! Authentication flows: `getServerInfo` login helpers, desktop QR (`reqqr`), and web QR (`id.zalo.me`).

pub mod login;
pub mod qr;
mod qr_sync;
pub mod renew;
pub mod webqr;
