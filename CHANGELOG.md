# Changelog

All notable changes to **Zaly** (`zaly`) will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

---

## [Unreleased]

---

## [0.1.0] - 2026-12-30

### Added
- **Pure Rust + GPUI Layered Workspace Architecture ([ADR 0001](docs/adr/0001-workspace-architecture.md)):**
  - Initial public release built across a 13-crate Pure Virtual Cargo Workspace (Rust Edition 2024, `resolver = "3"`) separating the headless core (`crates/zalo-*`) from the native GPU-accelerated GPUI desktop client (`crates/zaly-*` and `apps/zaly-desktop`) with zero WebView, Electron, or GTK dependencies.
  - Added Pure-Rust `cargo xtask` automation (`verify`, `arch-audit`, `package-linux`, `package-macos-dmg`, `release-manifest`, `gen-branding`, `gen-updater-keys`) enforcing downward DAG boundaries, `#![deny(unsafe_code)]`, clean-room documentation, and `<= 1,000` LOC module limits.
  - Added 3D glassmorphism branding assets (`assets/branding/`) and bilingual documentation (`README.md` in Vietnamese, `README.en.md` in English, and educational [TOS.md](TOS.md)).
- **Messaging, Sync-v2 Resilience & Proactive Session Lifecycle:**
  - Implemented proactive session renewal (`zpw_kt` -> `POST {aext}/api/exta/rnw`) in `zalo-protocol/src/auth/renew.rs` and `zalo-engine/src/session/renew.rs`, sealing rotated credentials in the encrypted session bundle.
  - Added full cross-device read-status synchronization (`clearUnreadInfo`, `clear_unread_msg`, `seenMsgs`, and self-originated `seen` controls) plus immediate unread counting and OS notifications for new and stranger threads.
  - Added encrypted SQLCipher persistence for Sync-v2 offline gaps and failed partitions (`sync_gaps`, `sync_failed_partitions`), bounded `0600` per-account `sync_errors.log` rotation, and WebSocket `WsCloseInfo` diagnostics.
  - Added live group `lockSendMsg` permission invalidation (`DomainEvent::GroupInfoInvalidated`), interactive ZInstant OA query buttons (`push_act`), rich-text ZStyle composer with HTML/Markdown paste and nested lists, sidebar **Pinned** filter, **Copy caption** action, inline Vietnamese phone detection with adjacent contact-card pairing, blocked-contacts privacy management, and a customizable 150-character friend-request greeting modal.
- **Security, Privacy, Media & Cross-Platform Integration:**
  - Envelope Encryption backed by the OS Keyring (`vn.muoi.zaly` -> `HKDF-SHA256` -> `AES-256-GCM` `session.json` and `SQLCipher AES-256` `zaly.db` with accent-insensitive Vietnamese FTS5 search), Anti-Peek Privacy Mode (`Ctrl/Cmd+Shift+H`), Argon2id App Lock (`Ctrl/Cmd+L`) with native OS unlock (Windows Hello, macOS Touch ID, Linux Polkit), and parallel multi-account profiles (up to 3 accounts).
  - Pure-Rust image/audio/video/document decoding (`image`, `jxl-oxide`, `symphonia`, `opus`, `rust_h264`, `rust_h265`, `rusty_vp9`, `vp8-decoder`, `fabric_av1`, `openh264`, `hayro`, `resvg`), ZRTC / Zavi SFU calling with pure-Rust DSP noise suppression (`AudioDenoiser`) and `tract-onnx` virtual backgrounds, 1:1 screenshot annotation editor (`Ctrl+Alt+S`), and offline OCR (Apple Vision on macOS, PP-OCRv5 ONNX on Linux/Windows).
  - Cross-platform OS shell integration: DPI-aware GDI Windows taskbar/tray unread badges, bounded pure-Rust Windows `CF_DIB`/`CF_DIBV5` clipboard image fallback, Windows `VS_VERSION_INFO` and non-solid bilingual (`en`/`vi`) Inno Setup installer (`Zaly-Setup-x64.exe`), polished macOS `.dmg` layout, Linux `.deb`/`.rpm`/`.AppImage`/`.tar.gz` packages, and HTTPS + SHA-256 + Ed25519 (`ring`) signed auto-updates.

[Unreleased]: https://github.com/zonprox/zaly/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/zonprox/zaly/releases/tag/v0.1.0
