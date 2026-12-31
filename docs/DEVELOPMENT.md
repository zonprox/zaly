# Zaly Development Guide

This guide covers toolchain setup, system dependencies, CLI flags, environment variables, `cargo xtask` automation, and testing conventions for Zaly.

---

## 1. Toolchain & System Dependencies

- **Rust Toolchain:** Pinned by `rust-toolchain.toml` (`stable` channel, Edition 2024, `rustfmt`, `clippy`).
- **Workspace Automation:** Pure-Rust `cargo xtask` (configured via `.cargo/config.toml` alias). No Python or shell scripts are used for build/release workflows.

### Linux (Ubuntu / Debian)
```bash
sudo apt-get update
sudo apt-get install -y \
  libvulkan-dev libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev \
  libxcb1-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev \
  libfontconfig1-dev libasound2-dev libopus-dev libdbus-1-dev libssl-dev \
  cmake pkg-config
```

### Linux (Fedora / RHEL)
```bash
sudo dnf install -y \
  gcc gcc-c++ cmake pkgconf-pkg-config openssl-devel dbus-devel \
  vulkan-loader-devel wayland-devel libxkbcommon-devel libxkbcommon-x11-devel \
  libxcb-devel fontconfig-devel alsa-lib-devel opus-devel
```

### Windows & macOS
- **Windows:** Visual Studio C++ Build Tools, CMake, Strawberry Perl + NASM (for `bundled-sqlcipher-vendored-openssl` and `openh264`), and optionally `ffmpeg` on `PATH` for camera/screen capture and Lightbox MP4 playback.
- **macOS:** Xcode Command Line Tools and `cmake` (`libopus` and `openh264` compile statically from bundled source; `openh264` falls back cleanly to portable C++ if `nasm` is absent on Linux/macOS). Optionally install `ffmpeg` only for camera/screen capture or Lightbox MP4 playback — image decoding (`image` + `jxl-oxide`), voice message decoding (`symphonia` + `opus`), and real-time call H.264 video decoding (`openh264`) require zero external codecs.

---

## 2. Common Commands (`cargo xtask`)

```bash
# Run the desktop client in development mode
cargo run --bin zaly

# Full mandatory verification gate:
# runs cargo check --workspace --all-targets,
#      cargo test --workspace -- --skip live,
#      cargo clippy --workspace --all-targets -- -D warnings,
#      cargo xtask arch-audit
cargo xtask verify

# Run architectural governance audit alone (forbidden deps, metadata, LOC report)
cargo xtask arch-audit
cargo xtask arch-audit --strict-loc 1000

# Build Linux packages (.deb, .rpm, .AppImage, .tar.gz) into dist/
cargo xtask package-linux deb appimage tarball

# Package a styled macOS DMG image (macOS runners)
cargo xtask package-macos-dmg --app dist/Zaly.app --out dist/Zaly-macos-arm64.dmg --volname Zaly

# Generate signed release manifest (latest.json + SHA256SUMS.txt)
cargo xtask release-manifest --version v0.2.0 --repo zonprox/zaly --assets-dir dist

# Generate an Ed25519 keypair for the auto-updater
cargo xtask gen-updater-keys

# Print unified workspace version
cargo xtask workspace-version

# Build optimized release binary
cargo build --release --bin zaly
```

---

## 3. CLI Flags (`apps/zaly-desktop/src/cli.rs`)

| Flag | Description |
| :--- | :--- |
| `--minimized` | Start minimized to the system tray when tray support is available (`env: ZALY_MINIMIZED=1`) |
| `--autostart` | Marked as launched automatically at OS login so `start_minimized` hides to tray only on autostart launches |
| `--account <UID>` | Launch or focus a specific account profile window |
| `--add-account` | Open a staging QR login window to add another account (up to `3` parallel accounts) |
| `--open-link <URL>` | Open a validated `zalo.me/g/` group invite link in-app (positional `https://zalo.me/g/...` URLs are also accepted) |
| `--lavapipe` | Force Mesa Lavapipe (`lvp_icd*.json`) software Vulkan ICD on Linux (`env: ZALY_LAVAPIPE=1`) |
| `--api-check` | Run headless live API read probes once and exit with status `0` or `1` (no GUI window; `env: ZALY_API_CHECK=1`) |
| `--api-watch [secs]` | Run headless live API probes continuously every `secs` seconds (default `60`, minimum `5`; `env: ZALY_API_WATCH`) |
| `--self-test` | Enable startup smoke self-test mode (`env: ZALY_SELF_TEST=1`) |
| `--headless` | Combined with `--self-test` (`--self-test --headless`) to skip showing/focusing the main GUI window (`env: ZALY_HEADLESS=1`) |
| `-h`, `--help` | Print CLI usage/help text and exit |

---

## 4. Environment Variables (`crates/zalo-domain/src/config.rs`)

All runtime environment variable reads are centralized in `ZaloCoreConfig` and `ZalyAppConfig`:

### Zalo Core & VoIP Variables
| Variable | Purpose |
| :--- | :--- |
| `ZALO_LAB_PROXY` | HTTP(S) proxy override for QR / WebQR lab debugging |
| `ZALO_TEST_IMEI` | IMEI override for live QR integration tests (`#[ignore]` / `live`) |
| `ZALO_USER_DATA` | Override call-engine metadata directory (`za-setup.json`) |
| `ZALO_SIDECAR_DEBUG` | Enable verbose Zalo wire/sidecar debug logging |
| `ZCALL_GROUP_SUBSCRIBE` | Override group SFU video subscribe mode |
| `ZCALL_DEBUG_MEDIA` | Enable verbose VoIP UDP relay/transport debug logs |
| `ZCALL_DUMP_SRTP` | Enable VoIP SRTP packet dump debugging |

### Zaly Desktop & Media Variables (`ZALY_*`)
| Variable | Purpose |
| :--- | :--- |
| `ZALY_STDERR` | Keep stdout/stderr attached to terminal instead of redirecting to `<data_dir>/app.log` |
| `ZALY_MINIMIZED` | Start minimized to the system tray (`1` / `true` / `yes`) |
| `ZALY_LAVAPIPE` | Force Mesa Lavapipe software Vulkan ICD + `LIBGL_ALWAYS_SOFTWARE=1` on Linux (`1` / `true` / `yes`) |
| `ZALY_SELF_TEST` | Enable smoke self-test mode (`1` / `true` / `yes`) |
| `ZALY_HEADLESS` | Enable headless self-test mode (`1` / `true` / `yes`) |
| `ZALY_API_CHECK` | Trigger single-shot headless API check (`1` / `true` / `yes`) |
| `ZALY_API_WATCH` | Trigger periodic headless API watch with interval in seconds |
| `ZALY_NO_DESKTOP_INSTALL` | Opt out of automatic `~/.local/share` `.desktop`/icon installation on Linux |
| `ZALY_SOUNDS_DIR` | Override directory for custom notification/ringtone sound files |
| `ZALY_UPDATE_MANIFEST_URL` | Override auto-updater manifest URL (`https://` or `http://localhost` / `127.0.0.1`) |
| `ZALY_UPDATER_PUBKEY` | Compile-time Base64 Ed25519 public key embedded via `option_env!` |
| `ZALY_WS_DEBUG` | Enable verbose WebSocket frame debug logging (`1`) |
| `ZALY_CALL_NOISE_SUPPRESSION` | Override microphone noise suppression (`AudioDenoiser` + PipeWire AEC); defaults to `ShellSettings.call_noise_suppression` when unset |
| `ZALY_FALLBACK_RELAYS` | Comma-separated fallback VoIP relay `host:port` list |
| `ZALY_CAMERA` | Preferred camera device path/identifier override |

---

## 5. Testing & Code Hygiene

- **Unit & integration tests:** `cargo test --workspace -- --skip live` runs all offline tests across all 13 workspace crates (live network tests require real credentials and are tagged `live`).
- **Formatting & lints:** `rustfmt.toml` and `clippy.toml` (`too-many-arguments-threshold = 8`) govern style. Root `[workspace.lints.clippy]` denies `dbg_macro`, `todo`, and `unimplemented`.
- **File modularity:** Keep `.rs` modules cohesive (target 200–600 LOC, hard ceiling 1,000 LOC checked via `cargo xtask arch-audit --strict-loc 1000`).
- **Localization & Clean-Room rule:** Keep all source code, tests, comments, logs, and technical Markdown docs in 100% idiomatic English (`README.md` is maintained in Vietnamese alongside `README.en.md` in English, enforced by `cargo xtask arch-audit`). Place bilingual Vietnamese/English UI copy exclusively inside `zalo_domain::i18n::t(lang, vi, en)`.
