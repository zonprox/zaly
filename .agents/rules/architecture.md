---
description: Core architecture, GPUI UI-thread isolation, RAM/media discipline, and cross-platform boundaries for Zaly (Muối).
---

# Architecture & Cross-Platform Rules

## 1. 100% Pure Rust + GPUI Stack
- Frontend uses **GPUI** (`gpui` `0.3.0` + `gpui-component` `1.2.0`) rendering natively via GPU (Vulkan on Linux, DirectX on Windows, Metal on macOS) in a single process.
- **Forbidden dependencies:** Electron, WebView wrappers, Dioxus, WebKitGTK, GTK, GDK, Cairo, Tauri, Wry, and Tao (enforced by `deny.toml` and `cargo xtask arch-audit`).
- Workspace crates are organized into two strict downward-only namespaces inside the virtual Cargo workspace:
  - Headless core (`crates/zalo-*`): `zalo-domain`, `zalo-protocol`, `zalo-content`, `zalo-storage`, `zalo-media`, `zalo-rtc`, `zalo-engine`.
  - GPUI desktop client (`crates/zaly-*` + `apps/zaly-desktop`): `zaly-assets`, `zaly-platform`, `zaly-state`, `zaly-ui`, and the thin binary root `apps/zaly-desktop` (`bin = "zaly"`).
- Never introduce upward imports (`zaly-state -> zaly-ui`), cyclic dependencies, or external relative workspace paths outside this repository.

## 2. Main UI Thread Isolation
- Never run blocking SQLite queries, network requests, file downloads, Argon2id hashing, image/video decoding, or update staging on the GPUI UI thread.
- Offload all I/O and heavy work via `zaly_state::runtime::spawn_bg` / `spawn_session_task` (Tokio), then marshal updates back into the 10 scoped GPUI `Entity<T>` stores (`SessionStore`, `ConversationStore`, `ChatStore`, `ComposerStore`, `InfoStore`, `SocialStore`, `PickerStore`, `CallStore`, `OverlayStore`, `SettingsStore`) managed by `zaly_state::AppRegistry` and call `cx.notify()`.
- Guard post-await store and `zalo-storage` SQLite writes with `session_gen` / `owner_uid` so account switching or logout never corrupts the active session.

## 3. RAM, Media & Rendering Hygiene
- Respect byte-budget LRU pools in `crates/zaly-state/src/media_cache.rs` (`media_pools.rs`) and release evicted/dropped GPU textures via `cx.drop_image()` / `window.drop_image()`.
- Keep animated GIF grid thumbnails static (frame 0) and animate at most one hovered item to avoid exhausting the shared GPUI GPU texture atlas.
- Do not add distracting infinite animations on always-visible navigation chrome or slow transitions on high-frequency keyboard actions.

## 4. Cross-Platform Boundaries (`linux` / `windows` / `macos`) & `#![deny(unsafe_code)]`
- Gate OS-specific crates (`gpui_platform` features, `ksni`, `zbus`, `windows-sys`, `rfd` features, target `rusqlite` features) strictly inside `[target.'cfg(target_os = "...")'.dependencies]` and `#[cfg(target_os = "...")]`.
- Keep OS shell integrations (`crates/zaly-platform/src/`) and media capture/decoding (`crates/zalo-media/src/{audio,video,screen,decode}/`) cleanly separated per OS (`linux.rs` / `windows.rs` / `macos.rs`) so Linux, Windows, and macOS CI runners compile cleanly.
- Use the unified single-best embedded codec stack (`image` + `jxl-oxide` for images, `opus` + `cpal` + pure-Rust `AudioDenoiser` + `AdaptiveOpusJitterBuffer` for VoIP audio, `symphonia` + `opus` for voice and container audio, pure-Rust `rust_h264` / `rust_h265` / `rusty_vp9` / `vp8-decoder` / `fabric_av1` for inline MP4/MOV/MKV/WebM playback and poster extraction, `tract-onnx` for on-device virtual background selfie segmentation, and bundled `openh264` behind `LiveVideoDecoder` for real-time H.264 call video). Any optional external `ffmpeg` usage is strictly scoped to OS camera/screen capture and legacy exotic container fallback (never required for standard MP4/MOV/MKV/WebM playback, images, voice, or live call video).
- Enforce `#![deny(unsafe_code)]` across all workspace crates, isolating unavoidable `unsafe` OS/process calls exclusively inside `APPROVED_UNSAFE_SUBMODULES` (`zalo-media/src/audio/devices/linux.rs`, `zalo-media/src/video/capture.rs` — zero `unsafe` in `decode/mod.rs` — and `zaly-platform` OS adapters: `memory.rs`, `process.rs`, `fs_stats.rs`, `clipboard/windows.rs`, `dock_badge/{macos,windows}.rs`, `notification/macos.rs`, `os_auth/{macos,windows}.rs`, `tray/windows.rs`, `sound/windows.rs`, `window_theme/windows.rs`, `screenshot/{windows,macos}.rs`, `hotkey_probe/{windows,macos}.rs`, `ocr/macos.rs`). `os_auth/linux.rs`, `screenshot/linux.rs`, `hotkey_probe/linux.rs`, and `clipboard/dib.rs` remain 100% safe Rust.
- Windows release binaries preserve `VS_VERSION_INFO` (`packaging/windows/zaly.rc`) with `strip = "none"` and rely exclusively on `gpui`'s built-in `RT_MANIFEST` (`SegmentHeap`, `PerMonitorV2`, `asInvoker`) without adding a duplicate manifest resource.
