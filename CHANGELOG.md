# Changelog

All notable changes to **Zaly** (`zaly`) will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

---

## [Unreleased]

---

## [0.2.0] - 2026-12-31

### Added
- **Pure-Rust SIMD Image Pipeline & JPEG Disk Cache:** Integrated `zune-jpeg` SIMD JPEG decoding and `fast_image_resize` SIMD resizing across `zalo-media`, `zalo-engine`, and `zaly-state`, encoding opaque cached thumbnails (`t256.jpg` Q82) and cached photos (Q92 JPEG) while retaining PNG only for images with alpha transparency and running bounded background compaction of legacy `.png` thumbnail entries.
- **3-Lane Priority Media Scheduler & Adaptive Preview Tiers:** Split media fetching into isolated priority lanes (`avatar_sem`, `chat_media_sem`, `lightbox_hd_sem`), added an adaptive `512px` standalone photo preview tier based on physical DPI dimensions, and added background center-cropped album tile decoding capped to `<= 50%` of the `Media` GPU pool budget.
- **Indexed SQLite Archive Queries:** Added the targeted partial index `idx_messages_thread_archive_ts` on `messages` (verified via `EXPLAIN QUERY PLAN`) for fast Info Panel media, video, file, and rich-link archive queries without write amplification on plain text rows.
- **Explicit Expired vs. Transient Media States & Availability Probe:** Separated `MediaFailureKind::Expired` (`404`/`410` or HTTP `200` non-media error payloads) from `MediaFailureKind::Transient` (`429`/`5xx`/network timeouts), added pre-Save-As availability checks before opening native file dialogs, added Lightbox preview-only fallback with OCR gating, and surfaced distinct Expired vs. Retryable states in chat media bubbles.
- **Desktop UX Upgrades:**
  - Resizable Info Panel (`260–640px` left-edge drag handle, double-click reset, persisted `info_panel_width`) with an adaptive `3–6` column media grid using fixed thumbnail fetch buckets.
  - Preserved partial text selection on secondary mouse-down with a *"Copy selected text"* context menu action above *"Copy message"*.
  - Plain-text spreadsheet paste (`Ctrl+Shift+V` / `Cmd+Shift+V`) normalizing `\r\n`/`\r` to `\n` while preserving `\t` tabs and bypassing rich HTML/file/image paste in both the main composer and media viewer.
  - Batch multi-select media/file download to a single chosen folder with `(1)` collision numbering, per-account `last_download_dir` persistence (with safe non-creating fallback if removed), and opt-in per-thread auto-download (`<= 20 MB`, max 2 concurrent downloads, paused under App Lock).
  - Lightbox fullscreen/restore (`F11` / `Ctrl+Cmd+F`) with a floating `✕` exit button and drag-safe backdrop click-to-close for both photos and videos, poll accidental-vote guard routing card clicks to the poll detail modal, and inline 16:9 `.mp4` file-attachment poster previews with live `% / MB` streaming download progress.

### Changed & Fixed
- **Protocol, CDN Redirect & Streaming Integrity Hardening:** Added `mdchat.me` and `*.mdchat.me` to Zalo cookie/photo host allowlists, enforced an SSRF-safe HTTPS redirect policy (`MAX_MEDIA_REDIRECTS = 5`) blocking raw IPv4/IPv6 literals, localhost/private suffixes, single-label hosts, and non-443 ports, scoped `Cookie` and `Referer: https://chat.zalo.me/` strictly to Zalo cookie hosts (`pool_max_idle_per_host(16)`, `.cookie_store(false)`), verified `Content-Length` before finalizing `.part` downloads, rejected `text/*` and `application/json` payloads on binary media responses, and added one-shot automatic corrupt-cache self-heal in the Lightbox video player.
- **VoIP Call Direction & Self-Event Filtering:** Added early exit on non-VoIP WebSocket frames before snapshot/config reads, enforced strict `is_self_call_event` and peer `"request"`-only incoming call gating (ignoring `"ring_ring"` and self `"request"` events), and prevented missed/unconnected incoming calls from synthesizing outgoing call bubbles or clearing composer drafts.
- **WebSocket Reconnect Queue Recovery & Notification Gating:** Appended missing offline queues (`510` 1-1, `511` group) on reconnect, propagated socket send errors to trigger backoff reconnect, persisted chat events before requesting `next_queue_page`, propagated `is_replay` so offline queue replays suppress notification/sound bursts while live `521/0` `groupMsgs` pushes notify normally, and guarded late `load_older`/`load_newer` error responses after thread switches.
- **Cross-Platform OS Hardening:** Deferred macOS menu window mutations via `cx.defer`, added serialized `UNUserNotificationCenter` notification cleanup when threads are read locally or synced cross-device, added an idempotent Windows 10 LTSC `WS_CAPTION` guard for non-fullscreen server-decorated windows, added Linux PipeWire `--media-role` (`Notification`, `Phone`, `Music`) with player fallback and child reaping, and added bounded X11 `xclip` image/file paste fallback.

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

[Unreleased]: https://github.com/zonprox/zaly/compare/v0.2.0...HEAD
[0.2.0]: https://github.com/zonprox/zaly/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/zonprox/zaly/releases/tag/v0.1.0
