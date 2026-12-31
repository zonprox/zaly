# Cross-Platform Build & Packaging Guide

**Zaly** (`zaly`) — a product by **Muối** — uses **GPUI** (`gpui` + `gpui-component`) with pure-Rust native GPU rendering across **Linux** (Wayland/X11 + Vulkan), **Windows** (Win32 + DirectX), and **macOS** (AppKit + Metal), powered by the modular `crates/zalo-*` core and `crates/zaly-*` desktop layers with zero WebView or GTK dependencies.

## Platform Architecture Summary

| Subsystem | Linux | Windows | macOS |
| :--- | :--- | :--- | :--- |
| **UI Engine** | GPUI (Wayland / X11 + Vulkan, `--lavapipe` fallback) | GPUI (Win32 + DirectX, Windows 10 1903+ / `18362`, `windows_subsystem = "windows"`) | GPUI (AppKit + Metal) |
| **System Tray & Badge** | `ksni` (D-Bus StatusNotifierItem, DPI-scaled icons, account submenu, left-click toggle) | Win32 `Shell_NotifyIconW` (`windows-sys`, `GetDpiForSystem` scaling, GDI `CreateFontW`/`GetGlyphOutlineW` badge, account submenu, left-click toggle) | `NSDockTile` unread badge (`dock_badge/macos.rs`) + Dock/Menu Bar account switcher (`menus.rs`) |
| **OS Unlock (App Lock)** | PolicyKit (`pkexec`, 100% safe Rust) | Windows Hello / CredUI (`CredUIPromptForWindowsCredentialsW`) | Touch ID / macOS Password (`LAContext` LocalAuthentication) |
| **Autostart** | `~/.config/autostart/zaly.desktop` (`--autostart`) | `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` (`Zaly --autostart`) | `~/Library/LaunchAgents/vn.muoi.zaly.plist` (`--autostart`) |
| **Keyring** | `keyring` v4 (`zbus-secret-service`, `crypto-rust`, `vn.muoi.zaly`, per-account `master_key_v1_<uid>`) | `keyring` v4 (Windows Credential Manager, `vn.muoi.zaly`, per-account `master_key_v1_<uid>`) | `keyring` v4 (Apple Keychain, `vn.muoi.zaly`, per-account `master_key_v1_<uid>`) |
| **Data Dir** | `$XDG_DATA_HOME/vn.muoi.zaly` | `%APPDATA%\vn.muoi.zaly` | `~/Library/Application Support/vn.muoi.zaly` |
| **Camera Capture** | `ffmpeg -f v4l2` (auto IR filter via sysfs/v4l2) | `ffmpeg -f dshow` (auto IR filter + UVC scaling) | `ffmpeg -f avfoundation` (`nv12` with `uyvy422` fallback) |
| **Screen Share** | `xdg-desktop-portal` ScreenCast (PipeWire/GStreamer) + `x11grab` fallback | `ffmpeg -f gdigrab -i desktop` | `ffmpeg -f avfoundation` (`Capture screen 0`) |
| **Sound Playback** | `pw-play` (`--media-role=Notification\|Phone\|Music`) / `gst-play-1.0` / `paplay` / `aplay` | Windows MCI (`winmm.dll`) / `ffplay` (`CREATE_NO_WINDOW`) | `afplay` |
| **Auto-Updater** | Atomic `rename()` on `.AppImage` / portable binary | Atomic `.old` swap + `.zip` extraction (`CREATE_NO_WINDOW`) | `.app.tar.gz` bundle swap + `open -n` |

---

## Local Packaging Builds

### Linux (`.rpm`, `.deb`, `.AppImage`, `.tar.gz`)

Linux packages are built into `dist/` by the Pure-Rust `cargo xtask package-linux` command using packaging metadata in `apps/zaly-desktop/Cargo.toml` and `packaging/linux/{zaly.desktop,vn.muoi.zaly.metainfo.xml}`.

#### Fedora / RHEL (`.rpm`)
CI builds `.rpm` packages inside a pinned `fedora:44` container (`rustup 1.29.4`). Locally on Fedora / RHEL:
```bash
sudo dnf install -y gcc gcc-c++ cmake pkgconf-pkg-config rpm-build \
  openssl-devel dbus-devel vulkan-loader-devel wayland-devel libxkbcommon-devel \
  libxkbcommon-x11-devel libxcb-devel fontconfig-devel alsa-lib-devel opus-devel
cargo xtask package-linux rpm
```
Note: `apps/zaly-desktop/build.rs` automatically resolves `/usr/lib64/libxkbcommon-x11.so.0` into `OUT_DIR` if `libxkbcommon-x11-devel` is not installed.

#### Debian / Ubuntu (`.deb`)
```bash
sudo apt install -y cmake pkg-config dpkg-dev libssl-dev libdbus-1-dev \
  libvulkan-dev libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev \
  libxcb1-dev libfontconfig1-dev libasound2-dev libopus-dev
cargo xtask package-linux deb
```

#### Universal Linux (`.AppImage` & Portable `.tar.gz`)
```bash
# Requires appimagetool in PATH (otherwise stages dist/Zaly.AppDir)
cargo xtask package-linux appimage tarball
```
Pass `--no-build` to reuse an existing `target/release/zaly` binary (`cargo xtask package-linux --no-build deb appimage tarball`).

### Windows (`x86_64-pc-windows-msvc`, Windows 10 1903+ / Build `18362`)
1. Install **Visual Studio Build Tools** (Desktop development with C++), **CMake** (`4.5.2` in CI, for `opus-sys`), **Strawberry Perl** (`5.42.3.2` in CI) + **NASM** (`3.2.0` in CI, for `bundled-sqlcipher-vendored-openssl`), and **Inno Setup 6** (`6.7.1` in CI, for `Zaly-Setup-x64.exe`).
2. Optionally install `ffmpeg` (`winget install Gyan.FFmpeg`) at runtime if using camera/screen capture in video calls.
3. Build (`apps/zaly-desktop/build.rs` embeds `packaging/windows/zaly.rc` with `#pragma code_page(65001)` + `VS_VERSION_INFO` and `assets/branding/zaly.ico` into `zaly.exe` via `embed-resource`, paired with `gpui`'s built-in `asInvoker`, `PerMonitorV2`, `SegmentHeap`, and Windows 10/11 `supportedOS` application manifest with zero duplicate `RT_MANIFEST`; Windows release builds keep `strip = "none"` to preserve clean PE metadata):
   ```powershell
   cargo build --release --bin zaly
   & "C:\Program Files (x86)\Inno Setup 6\ISCC.exe" "/DMyAppVersion=0.2.0" "packaging\windows\zaly.iss"
   ```
   CI produces **both** `Zaly-Setup-x64.exe` (non-solid `zip/9`, bilingual English/Vietnamese user-level install into `%LOCALAPPDATA%\Programs\Zaly` with `LICENSE` pre-install info, Start Menu/Desktop shortcuts, and Uninstaller/autostart cleanup — zero UAC required) **and** `zaly-windows-x64.zip` (Portable + Auto-Updater payload).

### macOS (`aarch64-apple-darwin` / `x86_64-apple-darwin`)
1. Install Xcode Command Line Tools and `cmake` (`libopus` is statically compiled from bundled source via `opusic-sys`, so no external `libopus.dylib` is required).
2. Build:
   ```bash
   cargo build --release --bin zaly
   ```
   CI renders `packaging/macos/Info.plist.template` with `cargo xtask workspace-version`, converts `assets/branding/zaly.png` into `Zaly.icns`, ad-hoc signs `Zaly.app`, builds a polished `.dmg` with custom `.VolumeIcon.icns`, background canvas, and `/Applications` layout via `cargo xtask package-macos-dmg` (with graceful `hdiutil` fallback), and emits both `Zaly-macos-<arch>.dmg` and `Zaly-macos-<arch>.app.tar.gz` for in-app auto-updates.

---

## GitHub Actions CI & Auto-Updater Signing

1. Generate an Ed25519 signing keypair once using Pure-Rust `xtask`:
   ```bash
   cargo xtask gen-updater-keys
   ```
2. Configure `UPDATER_SIGNING_KEY` and `UPDATER_PUBLIC_KEY` under **GitHub → Settings → Secrets and variables → Actions**.
   - **Optional environment protection:** For multi-maintainer repositories, you may create a GitHub Actions `release` environment restricted to protected `v*` tags (with required reviewers), move `UPDATER_SIGNING_KEY` into that environment's secrets, and add `environment: release` to the `publish-release` job in `.github/workflows/release.yml`.
3. **Manual test run (`workflow_dispatch`):**
   - Open **Actions → Cross-Platform Release → Run workflow** and select target platforms to build and upload workflow artifacts for verification without signing or publishing a GitHub Release (`UPDATER_SIGNING_KEY` is never exposed outside `v*` tag releases).
4. **Official release (`v*` tag):**
   - Push a `v*` tag (e.g. `git tag v0.2.0 && git push origin v0.2.0`) to build all platforms with `ZALY_UPDATER_PUBKEY` embedded, verify via `ring` that `UPDATER_SIGNING_KEY` matches `UPDATER_PUBLIC_KEY`, generate signed `latest.json` + `SHA256SUMS.txt` (`cargo xtask release-manifest --require-signing`), and publish the GitHub Release automatically.
