# Terms of Use & Educational Notice (Zaly)

**Last Updated:** 2026-12-30  
**Project:** Zaly (`zaly`) — Pure Rust + GPUI Desktop Client Architecture Study  
**Author:** Muối (`zonprox`)  
**License:** GNU General Public License v3.0 (`GPL-3.0-only`)

---

## 1. Educational & Research Purpose

**Zaly** is an independent, open-source software engineering project created strictly for **educational study, systems programming research, and technical learning** in modern **Rust (Edition 2024)** and GPU-accelerated native desktop UI (**GPUI**).

The repository demonstrates layered workspace architecture (`crates/zalo-*` and `crates/zaly-*`), local SQLCipher encrypted storage, OS Keyring envelope encryption, pure-Rust media/document decoding, and cross-platform native desktop integration across Linux, Windows, and macOS.

---

## 2. Strict Non-Affiliation & Third-Party Trademarks

- **No Affiliation:** Zaly is an independent personal project by **Muối** and is **completely unrelated to, not affiliated with, not endorsed by, and not sponsored by Zalo or VNG Corporation**.
- **Third-Party Marks:** `"Zalo"` and any related service marks are registered trademarks of VNG Corporation. Any protocol or interoperability references inside this educational codebase are nominative only and do not imply partnership, authorization, or official status.
- **Third-Party Services:** Zaly operates no backend servers, telemetry collectors, or commercial relay proxies. Any interaction with third-party messaging endpoints occurs solely at the user's initiative and remains governed by the respective service provider's terms of service and applicable laws.

---

## 3. Permitted Use & Prohibited Conduct

Subject to the terms of **`GPL-3.0-only`** ([LICENSE](LICENSE)) and [TRADEMARK.md](TRADEMARK.md), you may inspect, compile, and study the source code for personal and educational exploration.

You **must not** use Zaly, its codebase, or derived builds for any of the following:

1. **Commercial Misrepresentation:** Selling, packaging, or redistributing Zaly as an official Zalo client or as a commercial proprietary product.
2. **Automated Abuse or Spam:** Sending bulk unsolicited messages, operating spam bots, running automated multi-account farming, or bypassing anti-abuse and rate-limit safeguards.
3. **Trademark Misuse:** Distributing modified builds using the **"Zaly"** or **"Muối"** names, the `vn.muoi.zaly` identifier, or official branding assets (`assets/branding/`) in a way that implies endorsement or official provenance.
4. **License Non-Compliance:** Redistributing binaries or derivative works without providing complete corresponding source code under `GPL-3.0-only` and preserving upstream copyright/license notices.

---

## 4. Local Data & Security Responsibility

- All local credentials, SQLCipher databases (`zaly.db`), encryption keys (stored via OS Keyring service `vn.muoi.zaly`), and media caches stay strictly on your own device.
- You are solely responsible for securing your device, OS keyring, passcodes, and account credentials, as well as complying with local laws and any third-party platform terms you choose to access.

---

## 5. Disclaimer of Warranty & Limitation of Liability

In accordance with Sections 15 and 16 of the **GNU General Public License v3.0 (`GPL-3.0-only`)**, this software and documentation are provided **"AS IS"**, without warranty of any kind, express or implied, including without limitation implied warranties of merchantability, fitness for a particular purpose, or non-infringement.

In no event shall the authors or copyright holders be liable for any direct, indirect, incidental, special, exemplary, or consequential damages, account restrictions, or data loss arising from the use or inability to use this software.

---

## 6. Intellectual Property & Takedown Inquiries

Zaly respects third-party copyrights and trademarks. If you are a rights holder and believe any compatibility asset or documentation reference requires attribution adjustment or removal, please open an issue or submit a confidential notice via [GitHub Security Advisories](https://github.com/zonprox/zaly/security/advisories/new) so maintainers can review and act promptly.
