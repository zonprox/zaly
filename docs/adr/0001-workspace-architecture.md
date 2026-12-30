# ADR 0001: Pure Virtual Cargo Workspace & Layered Split (`zalo-*` / `zaly-*`)

- **Status:** Accepted
- **Date:** 2026-12-11
- **Scope:** Workspace layout, dependency DAG, state management, and build tooling across all Zaly crates.

---

## Context

Earlier iterations of Zaly combined legacy crate boundaries (`crates/zalo-core`, `crates/zalo-app`) with a large monolithic desktop crate (`apps/zaly-desktop`) containing:
- A 9,135-LOC `src/api.rs` bridge leaking raw `serde_json::Value` payloads between engine and UI.
- A 191-field `AppStore` struct coupled to global mutable `static` caches and duplicated action handlers across `src/app/`.
- Scattered `std::env::var` reads, mixed `unsafe` FFI blocks, and upward/cyclic imports between UI, state, i18n, and OS shell modules (`src/system/`).
- Shell and Python build/release helper scripts (`scripts/*.sh`, `scripts/*.py`) duplicated outside the Rust toolchain.

This coupling increased compile times, hindered headless testing of the Zalo core, risked session state leakage across logout/account switches, and made architectural boundaries difficult to enforce automatically.

---

## Decision

1. **Pure Virtual Cargo Workspace with Two Namespaces:**
   - **Headless Core (`crates/zalo-*`):**
     - `zalo-domain` (Layer 0): Pure DTOs, NewType IDs, typed errors, `i18n::Lang`, centralized configs (`ZaloCoreConfig`, `ZalyAppConfig`), canonical `vn.muoi.zaly` paths, `DomainEvent`, and port traits.
     - `zalo-protocol` (Layer 1): HTTP signing, crypto, QR/WebQR auth, proactive session renewal (`auth/renew.rs`), WebSocket (`WsCloseInfo`), Sync-v2 proto, and ZRTC/SRTP/RTP.
     - `zalo-content` (Layer 1): Pure parsers for Rich/ZInstant HTML+CSS, RTF/ZStyle, shortcodes, reactions, links, quotes, Vietnamese phone detection, and bounded document/OOXML/PDF-text extraction.
     - `zalo-storage` (Layer 2): SQLCipher WAL repositories, FTS5 search, migrations (`sync_gaps`, `sync_failed_partitions`), and OS Keyring Envelope Encryption vault.
     - `zalo-media` (Layer 2): Unified embedded codecs (`image` + `jxl-oxide`, `opus`/`cpal`, `symphonia` voice decode, `openh264` H.264 call decode), camera/screen capture, and pure-Rust PDF (`hayro`) & SVG (`resvg`) rasterizers.
     - `zalo-rtc` (Layer 3): 1-on-1 and Zavi SFU group call managers plus instance-owned `FrameHub` and `GroupCallStats`.
     - `zalo-engine` (Layer 3): Typed use-case services (`ZaloEngine`), `EventBus`, and `pub(crate)` `wire_mappers` absorbing all JSON translation.
   - **GPUI Desktop Client (`crates/zaly-*` + `apps/zaly-desktop`):**
     - `zaly-assets` (Layer 0): Single embedded registry for branding, SVG icons, sounds, emoji sprites, and RTC binary payloads.
     - `zaly-platform` (Layer 3): Instance-owned `PlatformServices` implementing OS shell ports (tray, notifications, dock badge, sound, autostart, emoji font, auto-updater, process/memory/fs stats).
     - `zaly-state` (Layer 4): `AppRegistry` GPUI `Global` managing 10 scoped `Entity<T>` stores, `MediaCache` GPUI `Global` with deferred `drop_image()`, `EventPump`, and deduplicated `actions::*`.
     - `zaly-ui` (Layer 5): Pure GPUI design primitives (`design/`) and vertical feature-sliced views (`features/`).
     - `apps/zaly-desktop` (Layer 6): Thin binary composition root (`main.rs`, `cli.rs`, `bootstrap.rs`, `selftest.rs`).
   - **Pure-Rust Tooling (`xtask/`):** Replaces `scripts/*.sh` and `scripts/*.py` with `cargo xtask {verify,arch-audit,package-linux,package-macos-dmg,release-manifest,gen-branding,gen-updater-keys,workspace-version}`.

2. **Elimination of `api.rs`, Global Session Statics, and Unchecked `unsafe`:**
   - Delete `src/api.rs`, `crates/zalo-core`, `crates/zalo-app`, and `scripts/`.
   - Enforce `#![deny(unsafe_code)]` at every crate root, isolating unavoidable OS/process `unsafe` exclusively inside audited submodules (`zalo-media/src/audio/devices/linux.rs`, `zalo-media/src/video/capture.rs` — zero `unsafe` in `decode/mod.rs` — and `zaly-platform` OS adapters).
   - Enforce downward DAG invariants, uniform workspace metadata, zero forbidden dependencies (GTK/WebView/Electron/Tauri), and file-size discipline via `cargo xtask arch-audit`.

3. **Backward Compatibility Preservation:**
   - Keep on-disk paths (`vn.muoi.zaly`), SQLCipher `zaly.db` schemas/migrations, OS keyring service/entry names (`vn.muoi.zaly` / `master_key_v1`), Zalo core env vars (`ZALO_*`, `ZCALL_*`), and Zalo wire protocol literals unchanged while standardizing desktop variables under `ZALY_*`.

---

## Consequences

- **Headless testability & reuse:** All `zalo-*` core crates compile and run unit/integration tests without GPUI or OS GUI toolkits.
- **Clean session isolation:** Logout and account switching reset `ZaloEngine` caches, `PlatformServices` state, `MediaCache`, and the 10 scoped GPUI stores deterministically via `session_gen` / `owner_uid` guards.
- **Automated governance:** `cargo xtask verify` checks compilation, tests, Clippy (`-D warnings`), and architectural invariants in a single Pure-Rust command across Linux, Windows, and macOS.
- **Trade-off:** Cross-layer features require explicit DTO/event definitions in `zalo-domain` and typed wiring in `zalo-engine` / `zaly-state`, trading quick ad-hoc shortcuts for strict compile-time boundaries.
