# Zaly (`zaly`)

> **Native GPU-accelerated desktop messaging & calling client built in pure Rust on GPUI — by Muối.**  
> Zero Electron · Zero WebView · Single lightweight binary for **Windows · macOS · Linux**.

[![License: GPL-3.0-only](https://img.shields.io/badge/License-GPL--3.0--only-blue.svg)](LICENSE)
[![Rust Edition 2024](https://img.shields.io/badge/Rust-Edition%202024-orange.svg)](rust-toolchain.toml)
[![Platforms](https://img.shields.io/badge/Platforms-Windows%20%7C%20macOS%20%7C%20Linux-brightgreen.svg)](#downloads)
[![CI Verification](https://github.com/zonprox/zaly/actions/workflows/ci.yml/badge.svg)](https://github.com/zonprox/zaly/actions/workflows/ci.yml)

[**Download Latest Release**](https://github.com/zonprox/zaly/releases/latest) · [**Changelog**](CHANGELOG.md) · [**Architecture**](docs/ARCHITECTURE.md) · [**Development Guide**](docs/DEVELOPMENT.md) · [**Packaging Guide**](docs/PACKAGING.md)

Zaly is built from the ground up by **Muối** in **Rust (Edition 2024)** and **GPUI**, compiling directly to each operating system's native GPU pipeline (**DirectX** on Windows, **Metal** on macOS, **Vulkan** on Linux with optional `--lavapipe` software fallback) for responsive 120Hz rendering without embedded browser overhead.

---

## Highlights

- **Muối (`muoi.net`) Blue Design System, Morphing Dock & Personalization:**
  - ~270 MB typical RAM even with large chat histories and media caches, featuring floating-island workspace cards (**Pure Canvas & Cloud Light**, **Pitch & Graphite Dark**, **OLED Pure Black**, and **Auto (System)** palettes anchored by Muối System Blue `#0071E3` / `#2997FF` / `#0066CC`), a slim frameless navigation dock with My Documents (Cloud) shortcut and bottom profile anchor, a 2-column Settings window with an in-app **Changelog** viewer, optional 60 FPS cap, and a **bilingual Vietnamese / English (`vi`/`en`) UI**.
  - **Morphing Dock & Mobile Narrow Mode:** Collapse the sidebar (`Ctrl/Cmd+B` or automatic `< 900px` narrow mode) into a 120Hz draggable floating unread pill with vertical spring snap, click or left-edge hover reveal, an unread quick-peek stack (up to 4 cards), 1:1 preview settings popover, and refined `< 600px` narrow mobile layout.
  - **Wallpapers, Custom Fonts & Fluid Zoom:** Global and per-thread chat wallpapers (gradient presets + custom images up to `25 MiB` behind a translucent composer), off-UI-thread system/user `.ttf`/`.otf` UI font selector with instant apply across Linux, Windows, and macOS, 6 zoom presets (`90%–200%`) via `SteppedSlider` plus manual input (`75%–200%`), and WCAG-contrasting text selection highlights.
- **Extended Emoji Reactions:**
  - Full support for all **82 standard protocol `(rType, rIcon)` reaction entries** plus **Unicode emoji reactions** (`rIcon` + deterministic UTF-16 `rType` hash).
  - Stateful reaction picker with **Standard (82)** tab, searchable **All Emojis** catalog, custom Unicode input, customizable drag-to-reorder personal quick-react bar, reactor-name hover popovers preferring contact aliases, and strict single-reaction-per-click behavior.
- **Anti-Peek Privacy Mode, Expandable App Lock & Local Encryption:**
  - **5 independent on-screen reveal-on-hover masks:** hide sidebar message previews (`••••••`), chat message content & composer, conversation/user avatars, contact/group names, and right-side info panel media/polls/board items.
  - Instant dock quick toggle + **`Ctrl+Shift+H`** (`Cmd+Shift+H` on macOS) shortcut with preset save/restore, plus **4 / 6 / 8-digit App Lock (`Ctrl+L` / `Cmd+L`)** featuring a frosted-glass lock card, auto-expanding segmented **OTP code inputs**, wrong-PIN shake, 3×4 keypad, and native **OS Unlock** (**Windows Hello / CredUI**, **macOS Touch ID / Password**, **Linux Polkit**).
  - Argon2id passcode storage inside SQLCipher `zaly.db`, capture-phase active-UI idle tracking (`Off / 1m / 5m / 15m / 30m / 1h` auto-lock), **wall-clock sleep/hibernate jump auto-lock (`>= 45s`)**, escalating **brute-force lockout** (`5` consecutive wrong attempts -> `30s` up to `300s` cooldown), and automatic OS notification preview masking while locked.
  - Optional suppression of *Typing*, *Delivered*, and *Seen* receipts, desktop notification preview hiding, local retention of recalled messages + dedicated Trash view with per-message `"Delete forever"` (2-step confirm), hidden conversations protected by a **4-digit PIN (Argon2id)**, and `SecurityWarning` alerts on legacy unencrypted sessions or incomplete logout wipes.
  - **SQLCipher AES-256** database (`zaly.db`) paired with **Envelope Encryption** backed by the OS Keyring (`vn.muoi.zaly` — Secret Service / Windows Credential Manager / Apple Keychain) and accent-insensitive Vietnamese **FTS5** search (< 50 ms).
- **1-on-1 & Group Calling, Pure-Rust DSP & On-Device Virtual Backgrounds:** Embedded VoIP and SFU engine (`opus` `0.4` + `cpal` audio, bundled `openh264` H.264 real-time call decoder, SRTP, Zavi SFU) supporting 1-on-1 audio/video calls, group meetings, **screen sharing**, native audio backends (PipeWire / WASAPI / CoreAudio), pure-Rust DSP microphone noise suppression (`AudioDenoiser`), anti-aliased downsampling & stateful upsampling, shared `AdaptiveOpusJitterBuffer`, pre-call **Audio & Calls** device testing (speaker chime, 4s record & A/B compare, live mic loopback monitor with level meter), live webcam preview with mirror flip, 6 color filters, and local on-device virtual backgrounds (blur, 4 built-in presets, custom image, and SHA-256 verified on-demand `tract-onnx` selfie segmentation), customizable quick-reply on call decline, and a **bounded RTP ingress guard** (`H264Assembler::pending` capped at `4` units, `512` packets/unit, `1024` total packets, `2 MiB`/unit, and `4 MiB` total) preventing unbounded RAM growth under sustained video packet loss.
- **Complete In-App Document Preview & Safe Folder Transfers:** Zero-disk-litter, in-RAM preview modal (`DocumentPreviewModal`) triggered from chat file bubbles and the info archive panel for `.pdf`, `.docx`, `.xlsx`/`.xls`/`.ods`/`.xlsb`, `.csv`/`.tsv`, `.svg`, and text/code/config formats (`.txt`, `.md`, `.json`, `.xml`, `.yaml`, `.toml`, `.log`, `.rs`, `.js`, `.ts`, `.py`, `.html`, `.css`, and related files):
  - Pure-Rust CPU PDF rendering (`hayro`, up to `8` pages with zoom and extracted-text fallback), sandboxed SVG rendering (`resvg` with external resource loading disabled), styled DOCX viewer, and multi-sheet spreadsheet tabs (bounded to `32` sheets × `100` rows × `30` columns).
  - Enforces a `10 MiB` max file size, OOXML anti-zip-bomb caps (`16 MiB`/entry, `32 MiB` total decompressed, `512` entries, XML depth `<= 64`, `15s` parse timeout), and a session-only RAM cache with clean GPU texture release.
  - **Zalo PC Folder Transfers (`fType == 1`):** Send bounded private `.zip` folder archives (`0700`/`0600` temp staging) and safely extract received folders with anti-zip-bomb, symlink, path-traversal, and Windows reserved-name guards.
- **Built-in 1:1 Screenshot Annotation Editor, Local Multi-Language OCR & Hotkey Studio:**
  - Single-monitor 1:1 fullscreen screenshot capture & annotation editor (`Ctrl+Alt+S` / `Cmd+Alt+S` with Zaly visible; `Ctrl+Alt+A` / `Cmd+Alt+A` to hide Zaly first; plus composer toolbar trigger) with 12 annotation tools (Select, Rect, Ellipse, unified Arrow, Line, Pen, Highlighter, IME Text, Callout, Step Number stamps, Blur, Mosaic), 1px arrow-key nudging, zoomable pixel magnifier loupe (`2x-12x`), and Copy / Save / Attach / Send actions.
  - 100% local offline OCR via built-in **Apple Vision** (`0 MB`) on macOS and pure-Rust **PP-OCRv5 Mobile ONNX** (`pure-onnx-ocr`) with SHA-256 verified on-demand language packs (`Latin Vi/En`, `CJK`, `Korean`, `Cyrillic`, `Thai`) on Linux and Windows—integrated into the screenshot editor, Lightbox / Media Viewer (with automatic text-in-image detection), and image message context menus.
  - Wide (`960x700`) 9-tab Settings window featuring **Audio & Calls** (device selectors, speaker/mic testing, webcam filters & virtual backgrounds, and auto-scrolling Sound lists), **Capture & OCR**, **Hotkey Studio** (live shortcut recorder + ShareX-style OS conflict probing), and **Data** (phone message sync anytime after login).
- **Complete Messaging & Productivity:**
  - Rich-text composer (`Aa` / ZStyle with persisted toolbar state, HTML & Markdown paste, nested multi-level `Tab`/`Shift+Tab` lists `1 -> a -> i -> A -> I`, `> 2000` UTF-16 auto-splitting preserving spans and mentions, per-thread draft persistence, and Business Card contact picker), selectable RTF messages, click-to-copy fenced code blocks / inline code / voucher codes, contact alias preference in senders/quotes/mentions, failed message **Retry**, group `lockSendMsg` enforcement, stranger auto-promotion on reply, and OA deleted-thread cutoff persistence.
  - Pure-Rust image decoding (`image` + `jxl-oxide`), in-process voice message decoding (`symphonia` + `opus` to PCM16 WAV), clustered photo/video albums (`Save all (N)` + `Save album to folder…` + single-tile save + persisted saved state) + fullscreen **Lightbox** (zoom, persisted rotation, full-res upgrade, corrupt video detection & guarded **Reload**, thumbnail filmstrip, embedded pure-Rust H.264/H.265/VP9/VP8/AV1/MJPEG + `symphonia`/`opus`/`cpal` video player for MP4/MOV/MKV/WebM with automatic `tkhd` rotation), GIF hover-to-replay (static frame 0 at rest), HD `240px` avatars, virtualized group member lists, sidebar `@` unread mention badges, priority-ordered search, animated stickers & emoji sprites, Signal v3 E2EE ciphertext cards, **group polls** with one-click duplication, reminders, and offline OA/VietQR bank transfer cards.
- **Desktop Integration, Storage Hygiene & Signed Auto-Updates:**
  - Start minimized (`--minimized` / `ZALY_MINIMIZED=1` / Settings toggle), tray left-click show/hide toggle with DPI-scaled icons, macOS `NSDockTile` unread badge, saved window size & `(x, y)` position restoration, Windows `zaly.ico` resource + `gpui` built-in manifest (`asInvoker`, `PerMonitorV2`, `SegmentHeap`, Windows 10/11 `supportedOS`), orphan `syncId` recovery, per-thread storage analyzer (`"Scanning cache…"`), and guided 3-step Sync-v2 phone history import.
  - In-app updater verifying HTTPS release allowlists across every redirect hop, `512 MiB` streaming cap, **SHA-256** digests, and **Ed25519** signatures via `ring`.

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

Zaly is organized as a **Pure Virtual Cargo Workspace** (Rust Edition 2024, `resolver = "3"`) split into a headless Zalo protocol/engine core (`crates/zalo-*`) and a native GPUI desktop client (`crates/zaly-*` + `apps/zaly-desktop`):

| Layer | Crate / Path | Responsibility |
| :---: | :--- | :--- |
| **0** | `crates/zalo-domain` | Pure domain models, NewType IDs, typed errors, `i18n::Lang`, centralized configs, hexagonal ports |
| **0** | `crates/zaly-assets` | Single embedded registry for branding, SVG icons, sounds, virtual backgrounds, emoji maps/sprites, `Inter` UI fonts, `CHANGELOG.md`, and RTC assets |
| **1** | `crates/zalo-protocol` | Zalo wire protocol: HTTP signing, crypto, QR/WebQR auth, WebSocket, Sync-v2 proto, ZRTC/SRTP/RTP |
| **1** | `crates/zalo-content` | Zero-I/O parsers: Rich/ZInstant HTML+CSS, RTF/ZStyle (with `>2000` UTF-16 splitting & nested lists), shortcodes, 82+Unicode reactions, links, code/vouchers, quotes, bounded document/OOXML/PDF-text parsers & safe zip extraction |
| **2** | `crates/zalo-storage` | SQLCipher WAL repositories, FTS5 search, migrations, drafts/albums/deleted-cutoff persistence, and OS Keyring Envelope Encryption vault |
| **2** | `crates/zalo-media` | Unified embedded codecs (`image` + `jxl-oxide`, `opus`/`cpal`, `symphonia` MP4/MKV/WebM/OGG/WAV audio+demux, `rust_h264`/`rust_h265`/`rusty_vp9`/`vp8-decoder`/`fabric_av1` inline video, `openh264` live call decode), pure-Rust DSP noise suppression (`AudioDenoiser`) & `AdaptiveOpusJitterBuffer`, camera/screen capture, pure-Rust PDF (`hayro`) & SVG (`resvg`) rasterizers, screenshot annotation exporter, on-device `tract-onnx` selfie segmentation & video filters, and pure-Rust PP-OCRv5 ONNX OCR (`pure-onnx-ocr`) |
| **3** | `crates/zalo-rtc` | 1-on-1 ZRTC & Zavi SFU group call engines, device preferences, and `FrameHub` video buffers |
| **3** | `crates/zalo-engine` | Typed application services, Sync-v2 orchestrator, realtime event bus, private wire mappers |
| **3** | `crates/zaly-platform` | Cross-platform OS shell: tray, notifications, dock badge, OS unlock (`os_auth`), sound, autostart, emoji font, auto-updater, private temp files |
| **4** | `crates/zaly-state` | 10 scoped GPUI `Entity<T>` stores, `AppRegistry` global, deduplicated actions, `EventPump`, `MediaCache` |
| **5** | `crates/zaly-ui` | Pure GPUI design system (`design/`) and vertical feature-sliced views (`features/`) |
| **6** | `apps/zaly-desktop` | Thin binary composition root (`bin = "zaly"`), CLI flags (`--minimized`, `--lavapipe`), `build.rs`, Windows manifest & Linux package metadata |
| **Tool** | `xtask/` | Pure-Rust automation CLI (`verify`, `arch-audit`, `package-linux`, `release-manifest`, `gen-updater-keys`) |

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) and [ADR 0001](docs/adr/0001-workspace-architecture.md) for the full dependency DAG, concurrency model, and security design.

---

## Building & Verification

```bash
# Run the desktop client in development mode
cargo run --bin zaly

# Run the mandatory full workspace verification gate
# (check, test --workspace -- --skip live, clippy -D warnings, arch-audit, optional cargo-deny)
cargo xtask verify

# Build optimized release binary
cargo build --release --bin zaly

# Package Linux release artifacts (.deb, .rpm, .AppImage, .tar.gz) into dist/
cargo xtask package-linux
```

For OS build dependencies, CLI flags (`--minimized`, `--lavapipe`, `--api-check`, `--api-watch`, `--self-test`, `--headless`), environment variables, and cross-platform packaging instructions, see [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md) and [docs/PACKAGING.md](docs/PACKAGING.md).

---

## Releases & Signed Auto-Updates

Pushing a `v*` tag (or running **Actions → Cross-Platform Release → Run workflow**) triggers [`.github/workflows/release.yml`](.github/workflows/release.yml), building Windows (`.exe`, `.zip`), macOS (`arm64` / `x64` `.dmg`, `.app.tar.gz`), and Linux (`.deb`, `.rpm`, `.AppImage`, `.tar.gz`) artifacts alongside `latest.json` and `SHA256SUMS.txt` via `cargo xtask release-manifest`.

To enable **Ed25519** signature verification in release builds, configure two GitHub Actions Secrets:
- `UPDATER_SIGNING_KEY`: Ed25519 private key (32-byte Base64 seed or PKCS#8 PEM) used by `cargo xtask release-manifest` to sign artifact SHA-256 digests in `latest.json`.
- `UPDATER_PUBLIC_KEY`: 32-byte Base64 Ed25519 public key embedded into release binaries at compile time via `ZALY_UPDATER_PUBKEY`.

Generate a fresh keypair locally with `cargo xtask gen-updater-keys`.

---

## License, Copyright & Trademark

- **Copyright:** Copyright © 2026 **Muối** (`zonprox`). Original source code in this repository is licensed under the **GNU General Public License v3.0 (`GPL-3.0-only`)** — see [LICENSE](LICENSE).
- **Forks & Copyleft Enforcement:** Under `GPL-3.0-only`, anyone may clone, fork, study, modify, and redistribute this software **only if** they preserve all copyright and license notices, publish the complete corresponding source code of any distributed modifications under `GPL-3.0-only`, and rebrand modified forks in accordance with [TRADEMARK.md](TRADEMARK.md). Distributing closed-source derivatives, stripping copyright/license headers, or reusing official branding on modified builds violates copyright and/or trademark policy.
- **Trademark:** The **"Zaly"** name, **"Muối"** brand, `vn.muoi.zaly` identifier, and official branding icons (`assets/branding/`) are protected under [TRADEMARK.md](TRADEMARK.md) (excluded from the source license per GPL-3.0 §7(e)).
- **Community & Security:** See [CONTRIBUTING.md](CONTRIBUTING.md), [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md), and [SECURITY.md](SECURITY.md).

## Legal Notice, Third-Party Assets & Disclaimer

- **Independent Interoperability Client:** **Zaly** is an independent clean-room Rust client developed by **Muối** for interoperability and is **not affiliated with, endorsed by, sponsored by, or officially connected to VNG Corporation or Zalo**. `"Zalo"` is a registered trademark of VNG Corporation, referenced strictly in a nominative sense to describe compatibility.
- **Third-Party Terms of Service & Use at Your Own Risk:** Accessing third-party messaging services through an unofficial client may be restricted by the service provider's Terms of Service. You are solely responsible for your account and compliance with applicable terms and local laws. This software is provided **"AS IS"**, without warranty of any kind (GPL-3.0 §§15–16).
- **Local Data Ownership:** All session credentials and message histories remain locally encrypted on the user's device; Zaly operates no central proxy or telemetry servers.
- **Third-Party Assets & Rights-Holder Inquiries:** Any third-party trademarks, emoji assets, or audio files referenced or bundled for display compatibility remain the sole property of their respective owners and are not claimed under Zaly's copyright. Rights holders requesting attribution updates or prompt asset removal may contact the maintainers via a GitHub Issue or [Private Security Advisory](https://github.com/zonprox/zaly/security/advisories/new).
