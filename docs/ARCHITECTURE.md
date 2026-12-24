# Zaly Architecture

Zaly is a pure-Rust, GPU-accelerated desktop client for Zalo built on **GPUI** (`gpui` + `gpui-component`). The workspace enforces a strict downward-only **Layered Directed Acyclic Graph (DAG)** separating the headless Zalo protocol and application engine (`crates/zalo-*`) from the native GPUI desktop client (`crates/zaly-*` and `apps/zaly-desktop`).

---

## 1. Layered Workspace DAG

```text
Layer 6: apps/zaly-desktop (package: zaly, bin: zaly)
           └─> zaly-ui, zaly-state, zaly-platform, zaly-assets, zalo-engine, zalo-domain

Layer 5: crates/zaly-ui
           └─> zaly-state, zalo-domain, zalo-content, zalo-assets

Layer 4: crates/zaly-state
           └─> zalo-engine, zalo-rtc, zaly-platform, zalo-content, zalo-domain, zaly-assets

Layer 3: crates/zalo-engine   ─> zalo-protocol, zalo-content, zalo-storage, zalo-media, zalo-rtc, zalo-domain, zaly-assets
         crates/zalo-rtc      ─> zalo-protocol, zalo-media, zalo-domain, zaly-assets
         crates/zaly-platform ─> zalo-domain, zaly-assets

Layer 2: crates/zalo-storage  ─> zalo-domain, zalo-content
         crates/zalo-media    ─> zalo-domain

Layer 1: crates/zalo-protocol ─> zalo-domain
         crates/zalo-content  ─> zalo-domain

Layer 0: crates/zalo-domain   ─> (no internal workspace dependencies)
         crates/zaly-assets   ─> (no internal workspace dependencies)

Tooling: xtask/               ─> (standalone workspace automation CLI)
```

### Boundary Invariants
- **Headless core (`crates/zalo-*`):** Contains zero GPUI, windowing, or OS tray dependencies. Any headless runner (such as `--api-check`) can drive `ZaloEngine` without initializing a GUI.
- **No upward or cyclic edges:** `zaly-state` never imports `zaly-ui`; `zaly-ui` never touches `zalo-engine`, `zalo-storage`, `zalo-protocol`, `zalo-media`, or `zaly-platform`; `zalo-protocol` never depends on `zalo-media`.
- **Typed crate boundaries:** `serde_json::Value` wire parsing is kept `pub(crate)` inside `zalo-protocol` and `zalo-engine::wire_mappers`. Public APIs pass strongly typed `zalo-domain` DTOs and `thiserror` errors (with `zalo-engine::diagnostics::api_probe` as the sole structured probe exception).
- **Single embedded asset source:** All branding icons, SVG vectors, notification/ringtone audio packs, built-in virtual background presets (`backgrounds`), emoji maps/sprites, Inter UI fonts (SIL OFL 1.1, loaded on Windows/Linux for macOS SF Pro parity), `CHANGELOG.md` (for the in-app Changelog viewer), and RTC binary payloads are embedded once in `crates/zaly-assets`.

---

## 2. State Management, Concurrency & Event Flow

### 10 Scoped GPUI Entity Stores + `AppRegistry`
Rather than a monolithic store or global `static` caches, `crates/zaly-state` registers a single GPUI `Global` named **`AppRegistry`** owning 10 scoped `Entity<T>` stores:

| Store | Responsibility |
| :--- | :--- |
| `SessionStore` | Login state, QR progress, `uid`, monotonic `session_gen`, active account profile |
| `ConversationStore` | Thread list, pinned/unread counters, conversation labels, sidebar filters |
| `ChatStore` | Active thread window (`MSG_WINDOW_KEEP` / `MSG_WINDOW_MAX`), search hits, poll cache, scroll requests |
| `ComposerStore` | Draft text, rich-text formatting (`ComposerFmt`), reply/edit targets, pending attachments |
| `InfoStore` | Right-hand thread inspector, person card cache, group metadata, media/file archives |
| `SocialStore` | Contacts, friend requests, group management state, notification center |
| `PickerStore` | Saved sticker packs, recent stickers, emoji/GIF picker tabs |
| `CallStore` | 1-on-1 & group `CallSnapshot` state, incoming call popup state, device lists |
| `OverlayStore` | Active modals/context menus, fullscreen lightbox, image rotation state, hover keys, toasts |
| `SettingsStore` | `ShellSettings`, `UpdateState`, `DisplayInfo` (refresh rate & display metadata) |

`AppRegistry` also holds `Arc<ZaloEngine>`, `Arc<PlatformServices>`, `Arc<zalo_rtc::FrameHub>`, `Arc<Mutex<CallWindowRegistry>>`, clipboard slots, and local UTC offset.

### Non-Blocking UI Thread & Event Pump
1. **UI Views (`zaly-ui`):** Observe only the specific `Entity<T>` store(s) they render and dispatch user intent through unified `zaly_state::actions::*` functions.
2. **Background Execution (`zaly_state::runtime`):** Database reads/writes, network requests, Argon2id PIN checks, media decoding, and update downloads run on Tokio via `spawn_bg` or `spawn_session_task`.
3. **Session Generation Guards:** Every async continuation checks `session_gen` and `owner_uid` before mutating GPUI entities or writing to `zalo-storage`, preventing stale tasks from leaking across logout or account switches.
4. **Typed Event Pump (`zaly_state::event_pump`):** Consumes `zalo_domain::events::DomainEvent` from `zalo_engine::EventBus` and `SystemEvent` from `PlatformServices`, updating the affected store(s) and calling `cx.notify()` without calling back into `zaly-ui`.

---

## 3. GPU Texture Atlas & RAM Hygiene

`crates/zaly-state/src/media_cache.rs` stores **`MediaCache`** as a GPUI `Global` backed by five byte-budgeted LRU pools (`media_pools.rs`):

| Pool | Entry Cap | Byte Budget |
| :--- | :---: | :---: |
| `Avatar` | 640 | 40 MiB |
| `Media` | 128 | 48 MiB |
| `LightboxHd` | 3 | 48 MiB |
| `Emoji` | 1,600 | 20 MiB |
| `Sticker` | 40 | 24 MiB |

- **Deferred GPU texture release:** Evicted or cleared `Arc<RenderImage>` handles are queued into `pending_drops` and released on the GPUI thread via `cx.drop_image()` / `window.drop_image()`. Document previews use a dedicated session-only `DocumentPreviewCache` (`6` entries / `48 MiB`) inside `OverlayStore` that queues evicted/reset `RenderImage` handles into `MediaCache` on close, logout, or account switch.
- **Tray memory compaction:** `MediaCache::trim_for_tray()` and `ZaloEngine::shrink_db_memory()` (`PRAGMA shrink_memory`) release idle GPU textures, SQLite page caches, and allocator arenas (`MemoryTrimPort::purge_allocator_memory()`) when minimized to the system tray.
- **Animation discipline:** GIF thumbnails render frame 0 statically at rest; only the actively hovered GIF decodes animation frames (`request_gif_hover_frames`).
- **Unified Embedded Codec Stack (`crates/zalo-media`):** Images use pure-Rust `image` + `jxl-oxide`, VoIP audio uses `opus` (`0.4`) + `cpal` with pure-Rust DSP `AudioDenoiser`, anti-aliased `StreamingDownsampler`, stateful `StreamingUpsampler`, and shared `AdaptiveOpusJitterBuffer`, voice and video audio decode in-process via `symphonia` (`isomp4`, `mkv`, `ogg`, `wav`, `aac`, `mp3`, `vorbis`, `flac`, `alac`, `adpcm`, `pcm`) + `opus`, inline Lightbox playback and poster extraction run 100% pure-Rust (`rust_h264` H.264/AVC, `rust_h265` H.265/HEVC, `rusty_vp9` VP9, `vp8-decoder` VP8, `fabric_av1` AV1, plus `image` MJPEG and ISO-BMFF `tkhd` rotation), camera preview and call video filters/virtual backgrounds run pure-Rust (`tract-onnx` MediaPipe Selfie Segmentation + `video/effects.rs`), and real-time H.264 call video decodes via bundled `openh264` behind `LiveVideoDecoder`. Optional external `ffmpeg` usage is scoped strictly to camera/screen capture (`video/capture.rs`, `screen/*`) and fallback for exotic legacy containers (`zaly-state/src/video_player_ffmpeg.rs`).

---

## 4. Safety (`#![deny(unsafe_code)]`) & OS Isolation

All 13 workspace crates enforce **`#![deny(unsafe_code)]`** at the crate root. Unavoidable FFI and OS-level system calls are strictly isolated inside audited submodules with explicit `// SAFETY:` invariants:

- **`crates/zalo-media`** (zero `unsafe` in `src/decode/mod.rs`, which uses bundled `openh264`):
  - `src/audio/devices/linux.rs` — `pre_exec` `prctl(PR_SET_PDEATHSIG)` for capture child cleanup
  - `src/video/capture.rs` — `pre_exec` `fcntl` `FD_CLOEXEC` handling
- **`crates/zaly-platform`**:
  - `src/memory.rs` — `mi_collect`, `malloc_trim`, `mallopt`
  - `src/process.rs` — early process stdio/`SIGPIPE`/Vulkan ICD setup (`init_process_early`)
  - `src/fs_stats.rs` — `statvfs` / `GetDiskFreeSpaceExW` (`DiskSpacePort`)
  - `src/dock_badge/macos.rs` — AppKit `NSDockTile.setBadgeLabel` unread badge dispatched to `NSOperationQueue::mainQueue`
  - `src/dock_badge/windows.rs` — Win32 COM `ITaskbarList3::SetOverlayIcon` taskbar unread overlay badge
  - `src/notification/macos.rs` — macOS `UNUserNotificationCenter` delegate & interactive notification actions
  - `src/os_auth/macos.rs` — macOS `LocalAuthentication` (`LAContext`) Touch ID / password verification
  - `src/os_auth/windows.rs` — Win32 `CredUIPromptForWindowsCredentialsW` Windows Hello / CredUI verification (`os_auth/linux.rs` remains 100% safe Rust using `pkexec`)
  - `src/tray/windows.rs` — Win32 `Shell_NotifyIconW` (with `GetDpiForSystem` DPI scaling)
  - `src/sound/windows.rs` — Win32 `mciSendStringW`

Platform-specific dependencies are isolated under `[target.'cfg(target_os = "...")'.dependencies]` and `linux.rs` / `windows.rs` / `macos.rs` adapters behind `zalo-domain::ports::platform`.

---

## 5. Configuration, On-Disk Data & Security (`vn.muoi.zaly`)

### Two-Tier Configuration (`crates/zalo-domain/src/config.rs`)
- **`ZaloCoreConfig`:** Preserves Zalo protocol and VoIP environment variables (`ZALO_LAB_PROXY`, `ZALO_TEST_IMEI`, `ZALO_USER_DATA`, `ZALO_SIDECAR_DEBUG`, `ZCALL_GROUP_SUBSCRIBE`, `ZCALL_DEBUG_MEDIA`, `ZCALL_DUMP_SRTP`, `ZALY_FALLBACK_RELAYS`, `ZALY_CAMERA`).
- **`ZalyAppConfig`:** Centralizes desktop/application `ZALY_*` flags (`ZALY_STDERR`, `ZALY_SELF_TEST`, `ZALY_HEADLESS`, `ZALY_MINIMIZED`, `ZALY_LAVAPIPE`, `ZALY_API_CHECK`, `ZALY_API_WATCH`, `ZALY_NO_DESKTOP_INSTALL`, `ZALY_SOUNDS_DIR`, `ZALY_UPDATE_MANIFEST_URL`, `ZALY_UPDATER_PUBKEY`, `ZALY_WS_DEBUG`, `ZALY_CALL_NOISE_SUPPRESSION`).

### Persistent Layout (`crates/zalo-domain/src/paths.rs`)
- **Linux:** `$XDG_DATA_HOME/vn.muoi.zaly` or `$HOME/.local/share/vn.muoi.zaly`
- **Windows:** `%APPDATA%\vn.muoi.zaly` (or `%LOCALAPPDATA%\vn.muoi.zaly`)
- **macOS:** `~/Library/Application Support/vn.muoi.zaly`

Inside `<data_dir>`:
- `session.json` — AES-256-GCM encrypted session credentials (AAD = `uid`)
- `accounts/<uid>/zaly.db` — SQLCipher AES-256 database with 3-connection WAL pool (`conn` writer, `read_conn` + `search_conn` `query_only = ON`), accent-insensitive Vietnamese FTS5 (`unicode61 remove_diacritics 2`), plus `deleted_threads`, `thread_drafts`, and `saved_albums` tables
- `accounts/<uid>/files/`, `accounts/<uid>/thumbs/`, `accounts/<uid>/wallpapers/`, & `accounts/<uid>/vbg_custom.png` — per-account downloaded attachments, thumbnails, AES-256-GCM encrypted (`.zenc`) custom chat wallpapers, and validated custom virtual background image
- `models/selfie_seg_v1/model.onnx` — on-demand SHA-256 verified MediaPipe Selfie Segmentation ONNX model (`tract-onnx`) for local blur/preset/custom virtual backgrounds
- `shell-settings.json` (including persisted Media Viewer bounds and `80%–200%` UI scale presets), `window-state.json` (saved chat window size & `(x, y)` coordinates), `app.log`, `thumbs/zalo-emoji-v3.ttf`, `updates/`, `zcall-devices.json`, `zaly-packs.json`
- **OS Keyring:** Service `vn.muoi.zaly`, entry `master_key_v1` (32-byte master key deriving per-purpose keys via HKDF-SHA256 with `salt = b"zaly-vault-v1"`).
- **Proxy Discovery (`zalo-protocol::proxy`):** Automatically resolves `ZALO_LAB_PROXY`, standard environment variables (`HTTPS_PROXY`, `ALL_PROXY`, `HTTP_PROXY`, `NO_PROXY`), and OS system proxy settings (GNOME `gsettings`, KDE `kreadconfig`, macOS `scutil --proxy`, Windows registry) for both `reqwest` and WebSocket HTTP `CONNECT` / SOCKS5 tunneling.
