<div align="center">

<img src="assets/branding/zaly-app-icon.svg" alt="Zaly 3D Glassmorphism App Icon" width="128" height="128" />

# Zaly (`zaly`)

**Native GPU-accelerated desktop messaging & calling client built in pure Rust on GPUI — by Muối.**  
Zero Electron · Zero WebView · Single lightweight binary for **Windows · macOS · Linux**.

[Vietnamese](README.md) | **English**

[![License: GPL-3.0-only](https://img.shields.io/badge/License-GPL--3.0--only-blue.svg)](LICENSE)
[![Rust Edition 2024](https://img.shields.io/badge/Rust-Edition%202024-orange.svg)](rust-toolchain.toml)
[![Platforms](https://img.shields.io/badge/Platforms-Windows%20%7C%20macOS%20%7C%20Linux-brightgreen.svg)](#downloads)
[![CI Verification](https://github.com/zonprox/zaly/actions/workflows/ci.yml/badge.svg)](https://github.com/zonprox/zaly/actions/workflows/ci.yml)

[**Download Latest Release**](https://github.com/zonprox/zaly/releases/latest) · [**Terms of Use (TOS)**](TOS.md) · [**Changelog**](CHANGELOG.md) · [**Architecture**](docs/ARCHITECTURE.md) · [**Development Guide**](docs/DEVELOPMENT.md)

</div>

---

> **Educational & Software Engineering Research Project:**  
> **Zaly** is written from scratch in **Rust (Edition 2024)** and **GPUI** as an open-source study of high-performance native desktop architecture. This project is **completely independent from and unrelated to Zalo or VNG Corporation**. See [TOS.md](TOS.md) and [TRADEMARK.md](TRADEMARK.md) for details.

---

## Screenshots

<div align="center">

| Light Workspace | Dark Workspace | QR Login Screen |
| :---: | :---: | :---: |
| <img src="docs/screenshots/workspace-light.png" alt="Zaly Light Workspace" width="280" /> | <img src="docs/screenshots/workspace-dark.png" alt="Zaly Dark Workspace" width="280" /> | <img src="docs/screenshots/login.png" alt="Zaly QR Login" width="280" /> |

</div>

---

## Highlights

- **Pure Rust + GPUI Direct GPU Rendering (120Hz):**
  - Compiles directly to each OS's native GPU pipeline (**DirectX** on Windows, **Metal** on macOS, **Vulkan** on Linux with optional `--lavapipe` software fallback), maintaining lean RAM (~270 MB even with large chat histories and media caches).
  - Supports Light, Dark, OLED Pure Black, and Auto (System) themes, a collapsible **Morphing Dock** (`Ctrl/Cmd+B` or `< 900px` narrow mode), global and per-thread wallpapers, system/user `.ttf`/`.otf` UI font selection, `80%–200%` fluid zoom, and a bilingual **Vietnamese / English (`vi`/`en`)** interface.
- **Local Encryption & Privacy Controls:**
  - **Envelope Encryption:** A 32-byte master key in the OS Keyring (`vn.muoi.zaly` — Secret Service, Windows Credential Manager, or Apple Keychain) derives per-purpose keys via `HKDF-SHA256` for `session.json` (`AES-256-GCM`) and per-account **SQLCipher AES-256** (`accounts/<uid>/zaly.db`) with accent-insensitive Vietnamese **FTS5** search.
  - **Anti-Peek Privacy Mode (`Ctrl/Cmd+Shift+H`):** Five independent on-screen reveal-on-hover masks for sidebar previews, chat bubbles/composer, avatars, names, and right info panel cards.
  - **Expandable App Lock (`Ctrl/Cmd+L`):** 4 / 6 / 8-digit **Argon2id** passcode lock with idle & sleep/hibernate auto-lock, brute-force cooldown, notification redaction, and native **OS Unlock** (**Windows Hello / CredUI**, **macOS Touch ID**, **Linux Polkit**).
  - **Privacy Management & Friend Greetings:** In-app **Blocked contacts** management under Settings → Privacy and a customizable **Add Friend Greeting** modal (150-character limit).
- **Parallel Multi-Account Profiles (Up to 3 Accounts):**
  - Run up to 3 accounts concurrently in separate native windows with isolated SQLCipher databases, OS Keyring entries (`master_key_v1_<uid>`), and window geometry, switchable from the sidebar avatar menu, OS tray/Dock menus, or `--account` / `--add-account` CLI flags.
- **Messaging, Sync Resilience & Embedded Media:**
  - Proactive session renewal (`zpw_kt`), real-time cross-device read-status synchronization (with macOS Notification Center read cleanup), immediate unread counting and OS notifications for new/stranger threads (suppressing burst alerts during offline queue replay while keeping live `521/0` pushes active), persistent Sync-v2 offline gap & failed-partition recovery (`sync_gaps`, `sync_failed_partitions`), and hardened VoIP direction/self-event gating.
  - Rich-text ZStyle composer, HTML/Markdown paste, plain-text spreadsheet paste (`Ctrl/Cmd+Shift+V`) preserving tabs, partial text selection preserved on right-click (*Copy selected text*), nested lists, automatic UTF-16 message splitting, per-thread drafts, a sidebar **Pinned** filter, inline Vietnamese phone detection with adjacent contact-card pairing, interactive ZInstant OA action buttons, and **Copy caption** support.
  - Resizable Info Panel (`260–640px`) with an adaptive `3–6` column media grid backed by indexed SQLite archive queries, batch multi-select media/file download with per-account last download folder memory and opt-in per-thread auto-download (`<= 20 MB`), poll accidental-vote guard, inline 16:9 `.mp4` attachment poster previews with live `% / MB` streaming progress, and Lightbox photo/video fullscreen (`F11` / `Ctrl+Cmd+F`).
  - **Pure-Rust SIMD Media & Document Stack:** SIMD image decoding & resizing (`zune-jpeg`, `fast_image_resize`, `image`, `jxl-oxide`) with a 3-lane priority media scheduler, JPEG Q82/Q92 disk caching, explicit expired-media vs. transient-error states with pre-Save-As availability probes, SSRF-safe media redirect & `mdchat.me` CDN support, voice decoding (`symphonia`, `opus`), inline Lightbox video playback (`rust_h264`, `rust_h265`, `rusty_vp9`, `vp8-decoder`, `fabric_av1`) with automatic corrupt-cache self-heal, bounded in-RAM document previews (`.pdf` via `hayro`, `.svg` via `resvg`, `.docx`, `.xlsx`/`.ods`/`.csv`), and full animated stickers.
- **1-on-1 & Group Calling, Screen Annotation & Offline OCR:**
  - Embedded ZRTC / Zavi SFU call engine (`opus` + `cpal` + bundled `openh264`), pure-Rust DSP noise suppression (`AudioDenoiser`), screen sharing, on-device `tract-onnx` virtual backgrounds, built-in 1:1 screenshot annotation editor (`Ctrl+Alt+S`), and local offline OCR (**Apple Vision** on macOS, pure-Rust **PP-OCRv5 ONNX** on Linux/Windows).
- **Signed Auto-Updates:**
  - Enforces HTTPS allowlists across every redirect hop, a `512 MiB` streaming cap, **SHA-256** verification, and **Ed25519** signature verification via `ring`.

---

## Downloads

Prebuilt installers, portable archives, `SHA256SUMS.txt`, and `latest.json` are published on [**GitHub Releases**](https://github.com/zonprox/zaly/releases/latest):

| Operating System | GPU Backend | Installer | Portable Archive | In-App Auto-Update |
| :--- | :--- | :--- | :--- | :--- |
| **Windows** (10 1903+ / 11 x64) | DirectX GPUI | `Zaly-Setup-x64.exe` (Zero-UAC User Setup) | `zaly-windows-x64.zip` | Supported (`.zip`) |
| **macOS** (Apple Silicon `arm64`) | Metal GPUI | `Zaly-macos-arm64.dmg` | `Zaly-macos-arm64.app.tar.gz` | Supported (`.app.tar.gz`) |
| **macOS** (Intel `x64`) | Metal GPUI | `Zaly-macos-x64.dmg` | `Zaly-macos-x64.app.tar.gz` | Supported (`.app.tar.gz`) |
| **Linux** (`x86_64` · Wayland & X11) | Vulkan GPUI | `.deb` (Debian/Ubuntu) · `.rpm` (Fedora/RHEL) | `Zaly-*-x86_64.AppImage` · `zaly-*-linux-x86_64.tar.gz` | Supported (`.AppImage`) |

Verify any downloaded artifact against the published checksum file:

```bash
sha256sum -c SHA256SUMS.txt --ignore-missing
```

---

## Workspace Architecture

Zaly is organized as a **Pure Virtual Cargo Workspace** (Rust Edition 2024, `resolver = "3"`) split into a headless protocol/application core (`crates/zalo-*`) and a native GPUI desktop client (`crates/zaly-*` + `apps/zaly-desktop`):

| Layer | Crate / Path | Responsibility |
| :---: | :--- | :--- |
| **0** | `crates/zalo-domain` | Pure domain models, NewType IDs, typed errors, `i18n::Lang`, centralized configs, hexagonal ports |
| **0** | `crates/zaly-assets` | Single embedded registry for branding, SVG icons, sounds, virtual backgrounds, emoji maps/sprites, `Inter` UI fonts, `CHANGELOG.md`, and RTC payloads |
| **1** | `crates/zalo-protocol` | Wire protocol: HTTP signing, crypto, QR/WebQR auth, proactive session renewal (`renew`), WebSocket, Sync-v2 proto, ZRTC/SRTP/RTP |
| **1** | `crates/zalo-content` | Zero-I/O parsers: Rich/ZInstant HTML+CSS, RTF/ZStyle, shortcodes, 82+Unicode reactions, links, Vietnamese phone detection, bounded document/OOXML/PDF-text parsers & safe zip extraction |
| **2** | `crates/zalo-storage` | SQLCipher WAL repositories, FTS5 search, migrations, `sync_gaps`/`sync_failed_partitions`, and OS Keyring Envelope Encryption vault |
| **2** | `crates/zalo-media` | Unified embedded codecs & SIMD image pipeline (`zune-jpeg` + `fast_image_resize`, `image` + `jxl-oxide`, `opus`/`cpal`, `symphonia`, `rust_h264`/`h265`/`vp9`/`vp8`/`av1`, `openh264`), pure-Rust DSP (`AudioDenoiser`), camera/screen capture, `hayro` PDF & `resvg` SVG rasterizers, `tract-onnx`, and PP-OCRv5 ONNX OCR |
| **3** | `crates/zalo-rtc` | 1-on-1 ZRTC & Zavi SFU group call engines, device preferences, and `FrameHub` video buffers |
| **3** | `crates/zalo-engine` | Typed application services, Sync-v2 orchestrator, realtime event bus, private wire mappers |
| **3** | `crates/zaly-platform` | Cross-platform OS shell: tray, notifications, dock/taskbar badge, `os_auth`, sound, autostart, bounded DIB clipboard fallback, auto-updater |
| **4** | `crates/zaly-state` | 10 scoped GPUI `Entity<T>` stores, `AppRegistry` global, deduplicated actions, `EventPump`, `MediaCache` |
| **5** | `crates/zaly-ui` | Pure GPUI design system (`design/`) and vertical feature-sliced views (`features/`) |
| **6** | `apps/zaly-desktop` | Thin binary composition root (`bin = "zaly"`), CLI flags, `build.rs`, Windows version/icon resource & Linux packaging metadata |
| **Tool** | `xtask/` | Pure-Rust automation CLI (`verify`, `arch-audit`, `package-linux`, `package-macos-dmg`, `release-manifest`, `gen-branding`, `gen-updater-keys`) |

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) and [ADR 0001](docs/adr/0001-workspace-architecture.md) for the complete dependency DAG, concurrency model, and security design.

---

## Building & Verification

All workspace verification and packaging tasks run via Pure-Rust `cargo xtask`:

```bash
# Run the desktop client in development mode
cargo run --bin zaly

# Run the mandatory full workspace verification gate
# (fmt, check, test --workspace -- --skip live, clippy -D warnings, arch-audit)
cargo xtask verify

# Build optimized release binary
cargo build --release --bin zaly

# Package Linux release artifacts (.deb, .rpm, .AppImage, .tar.gz) into dist/
cargo xtask package-linux
```

For OS build dependencies, CLI flags (`--minimized`, `--autostart`, `--account`, `--add-account`, `--open-link`, `--lavapipe`, `--api-check`, `--api-watch`, `--self-test`, `--headless`), environment variables, and cross-platform packaging instructions, see [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md) and [docs/PACKAGING.md](docs/PACKAGING.md).

---

## License, Copyright & Related Policies

- **Copyright & License:** Copyright © 2026 **Muối** (`zonprox`). Original source code in this repository is licensed under the **GNU General Public License v3.0 (`GPL-3.0-only`)** — see [LICENSE](LICENSE).
- **Educational Terms of Use:** [TOS.md](TOS.md)
- **Trademark & Fork Policy:** [TRADEMARK.md](TRADEMARK.md)
- **Security Policy:** [SECURITY.md](SECURITY.md)
- **Contributing & Code of Conduct:** [CONTRIBUTING.md](CONTRIBUTING.md) · [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md)
- **Changelog:** [CHANGELOG.md](CHANGELOG.md)
