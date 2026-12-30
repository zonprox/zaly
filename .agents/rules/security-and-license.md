---
description: Security, at-rest encryption, auto-updater integrity, GPL-3.0-only licensing, trademark, and anti-abuse rules for Zaly (Muối).
---

# Security, Licensing & Community Rules

## 1. At-Rest Data Security (`crates/zalo-storage/src/vault/`)
- Never write plaintext cookies, session tokens, `zpw_kt` refresh tokens, or encryption keys to disk or logs.
- Use cross-platform **Envelope Encryption**: a single 32-byte master key in the OS Keyring (service `vn.muoi.zaly`, entry `master_key_v1` — Secret Service / Windows Credential Manager / Apple Keychain) -> HKDF-SHA256 (`salt = b"zaly-vault-v1"`) -> AES-256-GCM for `session.json` (including sealed `refresh_token`, `session_end_ts`, and `last_renew_at`) + SQLCipher AES-256 (`accounts/<uid>/zaly.db`) for local message storage, plus `0600` per-account `sync_errors.log`.
- Keep hidden-conversation PIN verification off the UI thread (`Argon2id`) and fail closed on invalid/missing state.

## 2. Auto-Updater Integrity (`crates/zaly-platform/src/updater/`)
- Allow downloads **strictly over HTTPS** from `https://github.com/zonprox/zaly/releases/` and GitHub's official release asset hosts, enforcing the same allowlist on every HTTP redirect hop.
- Enforce `MAX_UPDATE_BYTES = 512 MiB`, verify `SHA-256` checksums on every downloaded package, and enforce `Ed25519` signature verification via `ring` whenever `ZALY_UPDATER_PUBKEY` is embedded at build time.
- Perform atomic replacement only for user-writable installs (AppImage, portable binary, macOS `.app`); never attempt unprivileged writes to system package paths (`/usr/bin`, `/opt`, `/nix`).

## 3. Licensing, Trademark & Anti-Abuse
- All workspace crates are licensed under **`GPL-3.0-only`** (`LICENSE`). Preserve GPL-3.0 headers/metadata across all crates.
- Respect [TOS.md](../../TOS.md) (strictly educational and research study, non-affiliation with Zalo or VNG Corporation) and [TRADEMARK.md](../../TRADEMARK.md): "Zaly", "Muối" product branding, `vn.muoi.zaly`, and official icons are protected project marks; public forks with behavioral modifications must rebrand.
- **Anti-Abuse:** Reject features or patches intended for bulk messaging, spam automation, or multi-account farming.
- **Independent disclaimer:** Always preserve clear disclosure that Zaly is an independent educational open-source project by Muối, not affiliated with VNG / Zalo.
