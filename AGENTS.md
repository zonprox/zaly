# AGENTS.md

Engineering standards, architecture invariants, and operational rules for **Zaly** (`zaly`) — a native GPU-accelerated Rust desktop client rebuilding Zalo's core for performance and extended capabilities, by **Muối**.

These rules apply to all human contributors and AI coding agents working in this repository. Detailed domain policies live in `.agents/rules/`:
- `.agents/rules/architecture.md` — Pure Rust + GPUI stack, UI-thread isolation, GPU/RAM hygiene, and OS boundaries.
- `.agents/rules/security-and-license.md` — Envelope encryption, SQLCipher, auto-updater integrity, `GPL-3.0-only`, trademark, and anti-abuse policy.
- `.agents/rules/verification.md` — Verification gate, database safety, and release packaging hygiene.

---

## 1. Workspace Architecture & Dependency DAG

Zaly uses a **Pure Virtual Cargo Workspace** (Rust Edition 2024, `resolver = "3"`) split cleanly into two namespaces:
- **`crates/zalo-*`**: Headless Rust rewrite of Zalo's protocol, content parsers, encrypted storage, media codecs, RTC calling, and application engine (zero GUI dependencies).
- **`crates/zaly-*` + `apps/zaly-desktop`**: Native GPUI desktop client, embedded assets, cross-platform desktop shell, scoped reactive state, and feature-sliced UI.

| Layer | Crate / Path | Responsibility | Allowed Internal Dependencies |
| :---: | :--- | :--- | :--- |
| **0** | `crates/zalo-domain` | Typed domain models, NewType IDs, errors, `i18n::Lang`, two-tier config, port traits (zero I/O) | *(none)* |
| **0** | `crates/zaly-assets` | Single embedded registry for branding, sounds, virtual backgrounds, emoji maps/sprites, SVG icons, UI fonts (`Inter`), RTC payloads | *(none)* |
| **1** | `crates/zalo-protocol` | Zalo wire protocol: HTTP signing, crypto, QR/WebQR, proactive renewal (`auth/renew.rs`), WebSocket (`WsCloseInfo`), Sync-v2 proto, ZRTC/SRTP/RTP | `zalo-domain` |
| **1** | `crates/zalo-content` | Pure zero-I/O parsers: Rich/ZInstant HTML+CSS, RTF/ZStyle, shortcodes, reactions, text/links/quotes, VN phone detection, bounded document/OOXML/PDF-text parsers | `zalo-domain` |
| **2** | `crates/zalo-storage` | SQLCipher WAL repositories, WAL read/search pools, migrations, `sync_gaps`/`sync_failed_partitions`, FTS5, Envelope Encryption keyring vault | `zalo-domain`, `zalo-content` |
| **2** | `crates/zalo-media` | Unified embedded codecs & SIMD image pipeline (`zune-jpeg` + `fast_image_resize`, `image` + `jxl-oxide`, `opus`/`cpal`, `symphonia` MP4/MKV/WebM/OGG/WAV audio+demux, `rust_h264` + `rust_h265` + `rusty_vp9` + `vp8-decoder` + `fabric_av1` inline video playback, `openh264` live call decode), pure-Rust DSP noise suppression (`AudioDenoiser`), anti-aliased/stateful resamplers, `AdaptiveOpusJitterBuffer`, camera/screen capture, video color filters & on-device `tract-onnx` selfie segmentation, pure-Rust PDF (`hayro`) & SVG (`resvg`) rasterizers, screenshot annotation exporter, and pure-Rust PP-OCRv5 ONNX OCR (`pure-onnx-ocr`) | `zalo-domain` |
| **3** | `crates/zalo-rtc` | 1-1 ZRTC & Zavi SFU group call engines, device selection, instance-owned video frame hub | `zalo-domain`, `zalo-protocol`, `zalo-media`, `zaly-assets` |
| **3** | `crates/zalo-engine` | Headless typed use-case services, Sync-v2 orchestrator, realtime event bus, private wire mappers | `zalo-domain`, `zalo-protocol`, `zalo-content`, `zalo-storage`, `zalo-media`, `zalo-rtc`, `zaly-assets` |
| **3** | `crates/zaly-platform` | Cross-platform OS shell (tray, notifications, dock/taskbar badge, sound, autostart, emoji font, bounded DIB clipboard fallback, updater) | `zalo-domain`, `zaly-assets` |
| **4** | `crates/zaly-state` | Scoped GPUI `Entity<T>` stores, `AppRegistry` global, deduplicated actions, event pump, GPU media cache | `zalo-domain`, `zalo-content`, `zalo-engine`, `zalo-rtc`, `zaly-platform`, `zaly-assets` |
| **5** | `crates/zaly-ui` | GPUI design system (`design/`) and vertical feature-sliced views (`features/`) | `zalo-domain`, `zalo-content`, `zaly-state`, `zaly-assets` |
| **6** | `apps/zaly-desktop` | Thin binary composition root (`bin = "zaly"`), CLI flags, `build.rs` (`VS_VERSION_INFO` + `gpui` `SegmentHeap` manifest), Linux packaging metadata | Layers 0–5 |
| **Tool** | `xtask/` | Pure-Rust automation CLI (`verify`, `arch-audit`, `package-linux`, `package-macos-dmg`, `release-manifest`, `gen-branding`, `gen-updater-keys`) | Workspace tooling only |

**Hard boundary rules:**
- Dependencies strictly flow **downward** (higher layer -> lower layer). Never introduce upward imports (`zaly-state -> zaly-ui`) or cycles (`i18n <-> zaly-platform`).
- `zaly-ui` communicates only with `zaly-state`, `zalo-domain`, `zalo-content`, and `zaly-assets` — never directly with `zalo-storage`, `zalo-protocol`, or OS syscalls.
- Embed every static asset exactly once in `crates/zaly-assets` from `assets/{backgrounds,branding,emoji,fonts,rtc,sounds}`; never duplicate `include_bytes!` across crates.

---

## 2. Mandatory Engineering Standards

1. **100% Pure Rust (Edition 2024) + GPUI:** Never add Electron, WebView, Dioxus, GTK, GDK, WebKitGTK, Cairo, Tauri, Wry, or Tao dependencies (enforced via `deny.toml` and `cargo xtask arch-audit`). Centralize all dependency versions in root `[workspace.dependencies]` and inherit `version.workspace`, `edition.workspace`, `license.workspace`, and `[lints] workspace = true` in every crate.
2. **Strict English Codebase & Docs; Bilingual README & UI:**
   - Write **100% concise, idiomatic English** in all source code (identifiers, function/test names, comments, doc-comments, logs, panics, internal errors) and **all `.md` documentation files except `README.md`** (`README.en.md`, `TOS.md`, `AGENTS.md`, `.agents/rules/*.md`, `CHANGELOG.md`, `TRADEMARK.md`, `SECURITY.md`, `CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`, `docs/*.md`, `.github/PULL_REQUEST_TEMPLATE.md`). Do not put Vietnamese prose or identifiers in code or technical Markdown files.
   - `README.md` is written in **Vietnamese** by default, paired with `README.en.md` in **100% English** (enforced by `cargo xtask arch-audit`).
   - Keep **only user-facing Zaly UI strings** bilingual Vietnamese/English (`vi`/`en`) controlled by the user's language setting via `i18n::t(lang, vi, en)` (and preserve wire-protocol literals where required by the Zalo protocol).
3. **Typed Boundaries & Zero Global Mutable State:**
   - Keep `serde_json::Value` wire parsing private inside `zalo-protocol` and `zalo-engine` wire mappers; public crate APIs must expose strongly-typed `zalo-domain` structs and typed `thiserror` errors.
   - Do not store session, call, cache, or UI hover state in global `static` / `OnceLock` / `thread_local!` variables. Use explicit dependency injection (`Arc<Service>`), trait ports, and scoped GPUI `Entity<T>` / `Global` state so logout/account switching resets cleanly with zero leakage.
4. **Never Block the Main UI Thread & Respect 120Hz GPUI Hygiene:**
   - Offload SQLite queries, network calls, file I/O, Argon2id hashing, media decoding, and update staging to Tokio background tasks, then marshal updates back into scoped GPUI `Entity<T>` stores and call `cx.notify()`.
   - Guard all post-await state and SQLite writes with `session_gen` / `owner_uid`.
   - Enforce byte-budget GPU LRU pools in `zaly-state` and release evicted/dropped GPU textures via `cx.drop_image()` / `window.drop_image()`. Keep animated GIF grid thumbnails static (frame 0) unless hovered.
5. **Safety, Zero Suppressions & Modular File Sizes:**
   - Enforce `#![deny(unsafe_code)]` on all pure-Rust crates. Isolate unavoidable `unsafe` OS/process calls strictly inside audited `APPROVED_UNSAFE_SUBMODULES` (`zalo-media` `audio/devices/linux.rs` and `video/capture.rs` — zero `unsafe` in `decode/mod.rs` — and `zaly-platform` OS adapters including `clipboard/windows.rs`, `dock_badge/macos.rs`, `dock_badge/windows.rs`, `notification/macos.rs`, `os_auth/macos.rs`, `os_auth/windows.rs`, `tray/windows.rs`, `sound/windows.rs`, `window_theme/windows.rs`, `screenshot/windows.rs`, `screenshot/macos.rs`, `hotkey_probe/windows.rs`, `hotkey_probe/macos.rs`, `ocr/macos.rs`, `memory.rs`, `process.rs`, `fs_stats.rs`) with explicit `// SAFETY:` invariants. `os_auth/linux.rs`, `screenshot/linux.rs`, `hotkey_probe/linux.rs`, and `clipboard/dib.rs` remain 100% safe Rust.
   - Never add blanket module-level `#[allow(dead_code)]`, `dbg!`, `todo!`, `unimplemented!`, or silent `catch`/fallback error swallowing.
   - Keep files cohesive and single-responsibility (target 200–600 LOC; keep files under 1,000 LOC via vertical feature slices).
6. **Cross-Platform Isolation (Linux · Windows · macOS):**
   - Isolate OS-specific crates under `[target.'cfg(target_os = "...")'.dependencies]` and separate platform backends into dedicated `linux.rs` / `windows.rs` / `macos.rs` modules behind clean traits.
7. **Environment Variable Policy:**
   - Preserve Zalo core protocol/engine variables untouched: `ZALO_LAB_PROXY`, `ZALO_TEST_IMEI`, `ZALO_USER_DATA`, `ZALO_SIDECAR_DEBUG`, `ZCALL_GROUP_SUBSCRIBE`.
   - Standardize all Zaly desktop/application environment variables under the `ZALY_*` prefix inside centralized typed config structs.

---

## 3. Security, Data & Community Invariants

- **At-Rest Encryption:** Never persist or log plaintext cookies, session tokens, `zpw_kt` refresh tokens, or keys. Preserve cross-platform Envelope Encryption (32-byte master key in OS Keyring service `vn.muoi.zaly` -> HKDF-SHA256 -> AES-256-GCM + SQLCipher AES-256 `zaly.db`) and `0600` per-account `sync_errors.log` permissions.
- **Storage Safety:** Keep heavy history/FTS5 reads on WAL `read_conn` / `search_conn` with bounded limits and verified indexes (`EXPLAIN QUERY PLAN`), and keep `sync_gaps` / `sync_failed_partitions` persisted cleanly with `wipe_all()` and `clear_sync_watermarks()` parity. Never wipe or reset `zaly.db` on transient `SQLITE_BUSY` errors. Always preserve backwards compatibility with on-disk `vn.muoi.zaly` data paths and `zaly.db` schema.
- **Auto-Updater Integrity:** Enforce HTTPS-only downloads from official GitHub Releases across all redirect hops, enforce the 512 MiB size cap, verify SHA-256 on every download, enforce Ed25519 verification via `ring` when `ZALY_UPDATER_PUBKEY` is embedded, and allow atomic self-replacement strictly on user-writable installs (never `/usr/bin`, `/opt`, or `/nix`).
- **License, Educational ToS, Trademark & Anti-Abuse:** Maintain `GPL-3.0-only` across all crates, uphold [TOS.md](TOS.md) (strictly educational/research study, non-affiliation with Zalo/VNG) and [TRADEMARK.md](TRADEMARK.md), and strictly reject bulk-messaging, spam, or multi-account automation features.
- **Packaging Notes (`v0.2.0`):** Keep Windows release binaries unstripped (`strip = "none"` in root `Cargo.toml`) with `VS_VERSION_INFO` in `packaging/windows/zaly.rc` and never embed a duplicate `RT_MANIFEST` (`gpui` provides `SegmentHeap`, `PerMonitorV2`, and `asInvoker`); build non-solid `zip/9` bilingual (`en`/`vi`) Inno Setup installers (`packaging/windows/zaly.iss`) and polished macOS `.dmg` images (`cargo xtask package-macos-dmg`).

---

## 4. Essential Commands & Verification Gate

Run all workspace automation via Pure Rust `cargo xtask` (no shell/Python scripts):

```bash
# Mandatory verification gate before declaring any task complete:
# runs cargo check --workspace --all-targets,
#      cargo test --workspace -- --skip live,
#      cargo clippy --workspace --all-targets -- -D warnings,
#      cargo xtask arch-audit
cargo xtask verify

# Individual tasks
cargo xtask arch-audit                  # Audit forbidden deps, workspace metadata, LOC budgets
cargo xtask workspace-version           # Print unified workspace version
cargo xtask package-linux deb appimage  # Build Linux packages into dist/
cargo xtask gen-branding                # Regenerate Zaly SVG, PNG, and multi-size ICO branding assets
cargo xtask gen-updater-keys            # Generate Ed25519 signing keypair via ring
cargo build --release --bin zaly        # Build optimized release binary
```

---

## 5. Agent Working Rules

- **Verify before claiming:** Base every architectural or completion claim on direct source inspection or real command output; never mark work done while `cargo xtask verify` fails.
- **Track CI & Release builds to pass all:** After every push to a branch or release tag (`v*`), actively track all triggered GitHub Actions workflows (`CI Verification`, `Cross-Platform Release`) until every job passes. If any CI or release job fails, inspect the failing job logs, fix the root cause without weakening tests or suppressing warnings, pass `cargo xtask verify`, amend/recommit the failing commit (updating the tag and cleaning up superseded failed runs when fixing a release), push again, and keep tracking until all CI and release jobs pass.
- **Preserve working tree safety:** Never run destructive git operations (`git reset --hard`, `git checkout -- .`, `git clean -fd`) unless explicitly instructed by the user.
- **Keep docs synchronized:** Whenever crate boundaries, CLI flags, environment variables, or build/packaging flows change, update `AGENTS.md`, `.agents/rules/*.md`, and `docs/*.md` in the same change set.
