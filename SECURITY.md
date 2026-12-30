# Security Policy

## Supported Versions

Security fixes are prioritized for the latest release of **Zaly** published on [GitHub Releases](https://github.com/zonprox/zaly/releases).

| Version | Supported |
| :--- | :---: |
| Latest (`0.1.x`) | Yes |
| Older releases | Best-effort (please upgrade) |

## Security Architecture Overview

- **Zero Third-Party Telemetry:** Zaly communicates only with the user's Zalo endpoints and official GitHub Releases (when checking for or downloading updates).
- **At-Rest Envelope Encryption (`crates/zalo-storage/src/vault/`):**
  - A single 32-byte random master key is stored in the OS Keyring under service `vn.muoi.zaly` (entry `master_key_v1` — Secret Service on Linux, Credential Manager on Windows, Keychain on macOS).
  - `HKDF-SHA256` (`salt = b"zaly-vault-v1"`) derives separate keys: a `session_key` (`info = "session-v1"`) for **AES-256-GCM** (`session.json`, sealing cookies, `zpw_kt` refresh tokens, `session_end_ts`, and `last_renew_at`, authenticated with `uid` as AAD) and a per-account `db_key(uid)` (`info = "db-v1:<uid>"`) for **SQLCipher AES-256** (`accounts/<uid>/zaly.db`).
  - Hidden-conversation PINs are verified off the UI thread using **Argon2id** (`argon2id$` prefix, with automatic upgrade from legacy hashes).
  - Restrictive local file permissions (`0700` directories, `0600` files on Unix) are enforced for session, database, and bounded diagnostic log artifacts (`sync_errors.log`, rotated at `512 KiB` and removed on logout wipe).
- **On-Screen Privacy Controls:**
  - Anti-Peek Privacy Mode masks sidebar previews, chat content & composer, avatars, names, and right info panel items on screen with reveal-on-hover and instant `Ctrl/Cmd+Shift+H` toggle.
  - Optional suppression of outgoing Typing, Delivered, and Seen receipts plus desktop notification preview hiding.
- **Auto-Updater Integrity (`crates/zaly-platform/src/updater/`):**
  - Metadata and package downloads enforce an **HTTPS-only** allowlist (`github.com/zonprox/zaly/releases/` and GitHub's official release asset CDN hosts) checked across **every HTTP redirect hop**.
  - Streaming downloads are capped at `512 MiB`, verified against the manifest **SHA-256** digest, and verified with **Ed25519** (`ring`) whenever `ZALY_UPDATER_PUBKEY` is embedded in the release binary.
  - Atomic binary replacement runs strictly on user-writable installs (AppImage, portable binary, macOS `.app` bundle) and refuses system package paths (`/usr/bin`, `/opt`, `/nix`).

## Reporting a Vulnerability

If you discover a security issue involving session leakage, local encryption, or the auto-updater, **please do not open a public GitHub issue before a fix is available**.

Instead, report it privately:
1. Open a [Private Vulnerability Report](https://github.com/zonprox/zaly/security/advisories/new) under **Security → Advisories** in the GitHub repository (`zonprox/zaly`).
2. Include the Zaly version, operating system, reproduction steps, and expected impact. Do not attach live session cookies or private keys.

## Scope Exclusions

Server-side behavior, rate limits, or account moderation policies of third-party services (VNG / Zalo) are outside Zaly's control and are not eligible as Zaly security vulnerabilities.

Valid reports are triaged and prioritized by **Muối** as quickly as possible.
