# Contributing to Zaly (`zaly`)

Thank you for contributing to **Zaly**, a native GPU-accelerated desktop client built by **Muối**. Bug reports, performance improvements, UX refinements, and well-tested Pull Requests are welcome.

All participants are expected to uphold our [Code of Conduct](CODE_OF_CONDUCT.md).

---

## Quick Contribution Workflow

1. Fork [`zonprox/zaly`](https://github.com/zonprox/zaly) and create a focused branch from `main` (for example `feat/anti-peek-shortcut` or `fix/call-audio-routing`).
2. Follow [Conventional Commits](https://www.conventionalcommits.org/) (`feat(...)`, `fix(...)`, `docs(...)`, `refactor(...)`, `chore(...)`).
3. Ensure the entire Pure-Rust verification gate passes locally before opening a PR:

```bash
cargo xtask verify
```

4. Fill out the Pull Request template with a concise description of the problem, root cause, and verification results (attach before/after screenshots for UI changes).

---

## Engineering Standards

- **100% Pure Rust (Edition 2024) + GPUI:** Never introduce Electron, WebView, Dioxus, GTK, GDK, WebKitGTK, Cairo, Tauri, Wry, or Tao dependencies (enforced by `deny.toml` and `cargo xtask arch-audit`). Centralize all dependency versions in root `[workspace.dependencies]`.
- **Strict Crate Layering:** Respect the downward-only workspace DAG:
  - Keep `crates/zalo-*` completely free of GUI dependencies.
  - Keep `crates/zaly-ui` decoupled from `zalo-storage`, `zalo-protocol`, `zalo-engine`, `std::fs`, `serde_json`, and OS syscalls (route UI actions through `zaly-state`).
  - Keep `serde_json::Value` wire parsing private inside `zalo-protocol` and `zalo-engine::wire_mappers`; public crate boundaries must expose strongly typed `zalo-domain` structs.
- **Non-Blocking UI Thread:** Offload SQLite queries, network calls, file I/O, Argon2id hashing, media decoding, and update staging onto Tokio (`zaly_state::runtime::spawn_bg` / `spawn_session_task`), guard post-await updates with `session_gen` / `owner_uid`, and release evicted GPU textures via `cx.drop_image()` / `window.drop_image()`.
- **Cross-Platform Isolation:** Gate OS-specific crates and modules under `[target.'cfg(target_os = "...")'.dependencies]` and `#[cfg(target_os = "...")]` so Linux, Windows, and macOS CI runners stay green.
- **English Codebase & Technical Docs; Bilingual README & UI:** Write all source code (identifiers, comments, doc-comments, logs, internal errors) and technical `.md` documentation in concise, idiomatic English. `README.md` is maintained in Vietnamese alongside `README.en.md` in English (enforced by `cargo xtask arch-audit`), and user-facing UI strings remain bilingual (`vi`/`en`) via `zalo_domain::i18n::t`.
- **Safety & File Modularity:** Preserve `#![deny(unsafe_code)]` across all workspace crates (isolating unavoidable FFI/OS `unsafe` inside audited submodules of `zalo-media` and `zaly-platform`), avoid blanket `#[allow(dead_code)]`, and keep files cohesive (target 200–600 LOC, hard ceiling `<= 1,000` LOC).
- **Data Security:** Never log or store plaintext cookies, tokens, or keys; preserve Envelope Encryption (`vn.muoi.zaly`), SQLCipher schema compatibility, and the auto-updater's HTTPS + redirect + SHA-256 + Ed25519 checks.

---

## Out-of-Scope Contributions (Anti-Abuse Policy)

Zaly is built for everyday personal and team communication. The project **does not accept** features or patches designed for bulk messaging, spam automation (including automated multi-tap reaction loops), multi-account farming, or bypassing account safety controls.

## Originality & Clean-Room Policy

All contributions must be your own original work or properly licensed under terms compatible with **`GPL-3.0-only`**. Do **not** submit decompiled or copied proprietary third-party source code, leaked credentials, or copyrighted third-party assets without explicit license rights.

## License, Educational ToS & Trademark

By submitting a contribution, you certify that you have the right to contribute the work and agree that your code is licensed under **GNU GPL v3.0 (`GPL-3.0-only`)** ([LICENSE](LICENSE)), aligns with the educational scope in [TOS.md](TOS.md), and respects the project trademark guidelines in [TRADEMARK.md](TRADEMARK.md).
