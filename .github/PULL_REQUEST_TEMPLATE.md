## Summary

<!-- Describe what this PR changes and why. Link related issues using `Closes #123`. -->

## Type of Change

- [ ] Bug fix (non-breaking change fixing an issue)
- [ ] New feature (non-breaking change adding functionality)
- [ ] Refactoring / cleanup (no functional change)
- [ ] Performance / RAM / GPU improvement
- [ ] Documentation / packaging / CI update

## Verification

- [ ] `cargo xtask verify` passes locally (`fmt`, `check`, `test --workspace -- --skip live`, `clippy -D warnings`, `cargo-deny`, `arch-audit`)
- [ ] Added or updated unit tests covering new behavior and edge cases
- [ ] Verified UI changes in both Light and Dark themes and both `vi` and `en` locales (if applicable)

## Architecture & Policy Checklist

- [ ] Respects downward-only workspace DAG (`zalo-*` headless, `zaly-ui` free of `std::fs` / `serde_json` / direct storage/protocol calls)
- [ ] No blocking I/O, network, SQLite, or heavy decoding on the GPUI UI thread; post-await writes guarded with `session_gen` / `owner_uid`
- [ ] All source code, comments, logs, and technical `.md` docs are in concise English (`README.md` in Vietnamese / `README.en.md` in English); user-facing UI strings are bilingual via `i18n::t`
- [ ] No secrets, session cookies, tokens, or personal data included in code, logs, or screenshots
- [ ] Complies with Zaly's educational scope ([TOS.md](TOS.md)), anti-abuse policy, and `GPL-3.0-only` license

## Screenshots / Recordings (if UI change)

<!-- Attach before/after screenshots or short clips for visual changes. -->
