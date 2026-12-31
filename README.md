<div align="center">

<img src="assets/branding/zaly-app-icon.svg" alt="Biểu tượng 3D Glassmorphism của Zaly" width="128" height="128" />

# Zaly (`zaly`)

**Ứng dụng nhắn tin & gọi điện desktop thuần Rust + GPUI tăng tốc phần cứng GPU — bởi Muối.**  
Không Electron · Không WebView · Một tệp nhị phân gọn nhẹ cho **Windows · macOS · Linux**.

**Tiếng Việt** | [English](README.en.md)

[![License: GPL-3.0-only](https://img.shields.io/badge/License-GPL--3.0--only-blue.svg)](LICENSE)
[![Rust Edition 2024](https://img.shields.io/badge/Rust-Edition%202024-orange.svg)](rust-toolchain.toml)
[![Platforms](https://img.shields.io/badge/Platforms-Windows%20%7C%20macOS%20%7C%20Linux-brightgreen.svg)](#tải-xuống)
[![CI Verification](https://github.com/zonprox/zaly/actions/workflows/ci.yml/badge.svg)](https://github.com/zonprox/zaly/actions/workflows/ci.yml)

[**Tải bản phát hành mới nhất**](https://github.com/zonprox/zaly/releases/latest) · [**Điều khoản học tập (TOS)**](TOS.md) · [**Nhật ký thay đổi**](CHANGELOG.md) · [**Kiến trúc**](docs/ARCHITECTURE.md) · [**Hướng dẫn phát triển**](docs/DEVELOPMENT.md)

</div>

---

> **Dự án mã nguồn mở phục vụ học tập & nghiên cứu kỹ thuật:**  
> **Zaly** được xây dựng hoàn toàn từ đầu bằng **Rust (Edition 2024)** và **GPUI** như một dự án học tập kiến trúc phần mềm desktop hiệu năng cao. Dự án **hoàn toàn độc lập, không liên kết, không đại diện và không được tài trợ bởi Zalo hay VNG Corporation**. Vui lòng xem chi tiết tại [TOS.md](TOS.md) và [TRADEMARK.md](TRADEMARK.md).

---

## Giao diện ứng dụng

<div align="center">

| Giao diện Sáng (Light Workspace) | Giao diện Tối (Dark Workspace) | Màn hình đăng nhập QR |
| :---: | :---: | :---: |
| <img src="docs/screenshots/workspace-light.png" alt="Zaly Light Workspace" width="280" /> | <img src="docs/screenshots/workspace-dark.png" alt="Zaly Dark Workspace" width="280" /> | <img src="docs/screenshots/login.png" alt="Zaly QR Login" width="280" /> |

</div>

---

## Điểm nổi bật

- **Thuần Rust + GPUI dựng hình GPU trực tiếp (120Hz):**
  - Biên dịch trực tiếp xuống pipeline GPU bản địa của từng hệ điều hành (**DirectX** trên Windows, **Metal** trên macOS, **Vulkan** trên Linux kèm tùy chọn `--lavapipe`), tiêu thụ RAM gọn (~270 MB ngay cả với lịch sử trò chuyện lớn và bộ nhớ đệm media).
  - Hỗ trợ giao diện Sáng / Tối / OLED Đen thuần / Tự động theo hệ thống, **Morphing Dock** khi thu gọn thanh bên (`Ctrl/Cmd+B` hoặc cửa sổ hẹp `< 900px`), ảnh nền toàn cục hoặc theo từng hội thoại, tùy chọn phông chữ hệ thống, thu phóng `80%–200%`, và giao diện song ngữ **Tiếng Việt / English**.
- **Bảo mật dữ liệu cục bộ & Quyền riêng tư:**
  - **Mã hóa phong bì (Envelope Encryption):** Khóa chủ 32 byte lưu trong OS Keyring (`vn.muoi.zaly` — Secret Service / Windows Credential Manager / Apple Keychain), dẫn xuất qua `HKDF-SHA256` cho `session.json` (`AES-256-GCM`) và cơ sở dữ liệu cục bộ **SQLCipher AES-256** (`accounts/<uid>/zaly.db`) kèm tìm kiếm **FTS5** không phân biệt dấu tiếng Việt.
  - **Chế độ Chống nhìn trộm (Anti-Peek, `Ctrl/Cmd+Shift+H`):** Che nội dung xem trước ở thanh bên, khung chat, ảnh đại diện, tên liên hệ và bảng thông tin, tự hiện khi rê chuột.
  - **Khóa ứng dụng (`Ctrl/Cmd+L`):** Mã PIN 4 / 6 / 8 chữ số băm **Argon2id**, tự khóa khi rảnh hoặc ngủ máy, khóa tạm khi nhập sai nhiều lần, hỗ trợ mở khóa sinh trắc học/hệ thống (**Windows Hello**, **macOS Touch ID**, **Linux Polkit**).
  - **Quản lý danh sách chặn & Lời mời kết bạn:** Quản lý danh sách người dùng bị chặn ngay trong Cài đặt → Quyền riêng tư và hộp thoại tùy chỉnh lời chào kết bạn (tối đa 150 ký tự).
- **Đa tài khoản song song (tối đa 3 tài khoản):**
  - Mở đồng thời tối đa 3 cửa sổ tài khoản với cơ sở dữ liệu SQLCipher, khóa Keyring (`master_key_v1_<uid>`) và vùng lưu trữ tách biệt, chuyển nhanh qua menu ảnh đại diện, khay hệ thống hoặc cờ CLI `--account` / `--add-account`.
- **Nhắn tin, Đồng bộ & Đa phương tiện đầy đủ:**
  - Tự động gia hạn phiên làm việc chủ động (`zpw_kt`), đồng bộ trạng thái đã đọc đa thiết bị theo thời gian thực (tự động dọn thông báo đã đọc trên macOS Notification Center), đếm chưa đọc & thông báo ngay cho luồng hội thoại mới (lọc thông báo hàng loạt khi đồng bộ lại hàng đợi ngoại tuyến), theo dõi và phục hồi khoảng trống đồng bộ Sync-v2 (`sync_gaps`, `sync_failed_partitions`), và phân biệt hướng cuộc gọi VoIP (`request` và `ring_ring`).
  - Trình soạn thảo RTF (`Aa` / ZStyle), dán HTML/Markdown, dán văn bản thuần giữ tab cho bảng tính (`Ctrl/Cmd+Shift+V`), sao chép đoạn văn bản đã chọn bằng chuột phải, danh sách lồng nhau, tự tách tin nhắn dài, lưu nháp theo từng cuộc trò chuyện, bộ lọc **Đã ghim** ở thanh bên, nhận diện số điện thoại Việt Nam nội tuyến & ghép thẻ danh thiếp liền kề, nút tương tác ZInstant OA, và sao chép chú thích ảnh.
  - Bảng thông tin kéo giãn độ rộng (`260–640px`) với lưới ảnh thích ứng `3–6` cột truy vấn theo chỉ mục cục bộ SQLite, tải xuống hàng loạt nhiều mục chọn kèm nhớ thư mục tải gần nhất và tùy chọn tự tải theo từng hội thoại (`<= 20 MB`), bảo vệ bấm nhầm bình chọn, xem trước poster `16:9` cho tệp `.mp4` kèm tiến trình tải `% / MB`, và chế độ toàn màn hình Lightbox (`F11` / `Ctrl+Cmd+F`) cho cả ảnh và video.
  - **Giải mã & đường ống media thuần Rust SIMD:** Giải mã/thu phóng ảnh tăng tốc SIMD (`zune-jpeg`, `fast_image_resize`, `image`, `jxl-oxide`) với bộ lập lịch 3 làn ưu tiên, bộ đệm đĩa thumbnail JPEG Q82, phân biệt trạng thái media hết hạn với lỗi mạng tạm thời, tin nhắn thoại (`symphonia`, `opus`), trình phát video nội tuyến (`rust_h264`, `rust_h265`, `rusty_vp9`, `vp8-decoder`, `fabric_av1`), xem tài liệu trực tiếp trong RAM (`.pdf` qua `hayro`, `.svg` qua `resvg`, `.docx`, `.xlsx`/`.ods`/`.csv`), sticker động đầy đủ và Lightbox HD.
- **Gọi thoại / Video 1-1 & Nhóm, Chụp màn hình & OCR ngoại tuyến:**
  - Engine gọi ZRTC / Zavi SFU (`opus` + `cpal` + `openh264`), lọc ồn DSP thuần Rust (`AudioDenoiser`), chia sẻ màn hình, phông nền ảo trên thiết bị (`tract-onnx`), cùng công cụ chụp/chú thích màn hình (`Ctrl+Alt+S`) và nhận diện chữ ngoại tuyến (**Apple Vision** trên macOS, **PP-OCRv5 ONNX** trên Linux/Windows).
- **Cập nhật tự động có chữ ký số:**
  - Kiểm tra bản phát hành chính thức qua HTTPS (mọi bước chuyển hướng), giới hạn dung lượng `512 MiB`, đối chiếu **SHA-256** và xác thực chữ ký **Ed25519** (`ring`).

---

## Tải xuống

Các gói cài đặt, bản portable, `SHA256SUMS.txt` và `latest.json` được phát hành tại [**GitHub Releases**](https://github.com/zonprox/zaly/releases/latest):

| Hệ điều hành | Backend GPU | Bộ cài đặt | Bản Portable | Cập nhật trong ứng dụng |
| :--- | :--- | :--- | :--- | :--- |
| **Windows** (10 1903+ / 11 x64) | DirectX GPUI | `Zaly-Setup-x64.exe` (Cài mức người dùng, không cần UAC) | `zaly-windows-x64.zip` | Hỗ trợ (`.zip`) |
| **macOS** (Apple Silicon `arm64`) | Metal GPUI | `Zaly-macos-arm64.dmg` | `Zaly-macos-arm64.app.tar.gz` | Hỗ trợ (`.app.tar.gz`) |
| **macOS** (Intel `x64`) | Metal GPUI | `Zaly-macos-x64.dmg` | `Zaly-macos-x64.app.tar.gz` | Hỗ trợ (`.app.tar.gz`) |
| **Linux** (`x86_64` · Wayland & X11) | Vulkan GPUI | `.deb` (Debian/Ubuntu) · `.rpm` (Fedora/RHEL) | `Zaly-*-x86_64.AppImage` · `zaly-*-linux-x86_64.tar.gz` | Hỗ trợ (`.AppImage`) |

Kiểm tra toàn vẹn tệp tải xuống bằng checksum:

```bash
sha256sum -c SHA256SUMS.txt --ignore-missing
```

---

## Kiến trúc Workspace

Zaly sử dụng **Pure Virtual Cargo Workspace** (Rust Edition 2024, `resolver = "3"`) chia tách rõ ràng giữa lõi giao thức/nghiệp vụ không giao diện (`crates/zalo-*`) và ứng dụng desktop GPUI (`crates/zaly-*` + `apps/zaly-desktop`):

| Tầng | Crate / Thư mục | Trách nhiệm chính |
| :---: | :--- | :--- |
| **0** | `crates/zalo-domain` | Mô hình dữ liệu thuần, NewType ID, lỗi định kiểu, `i18n::Lang`, cấu hình tập trung, trait cổng |
| **0** | `crates/zaly-assets` | Kho nhúng duy nhất cho icon thương hiệu, SVG, âm thanh, phông nền ảo, sprite emoji, font `Inter`, `CHANGELOG.md`, dữ liệu RTC |
| **1** | `crates/zalo-protocol` | Giao thức mạng: ký HTTP, mã hóa, đăng nhập QR/WebQR, gia hạn phiên (`renew`), WebSocket, Sync-v2 proto, ZRTC/SRTP/RTP |
| **1** | `crates/zalo-content` | Bộ phân tích thuần zero-I/O: Rich/ZInstant HTML+CSS, RTF/ZStyle, shortcode, reaction, liên kết, số điện thoại VN, trích xuất tài liệu & zip an toàn |
| **2** | `crates/zalo-storage` | Lưu trữ SQLCipher WAL, tìm kiếm FTS5, migration, `sync_gaps`/`sync_failed_partitions`, kho khóa Envelope Encryption |
| **2** | `crates/zalo-media` | Codec nhúng & đường ống ảnh SIMD (`zune-jpeg`, `fast_image_resize`, `image`, `jxl-oxide`, `opus`, `cpal`, `symphonia`, `rust_h264`/`h265`/`vp9`/`vp8`/`av1`, `openh264`), DSP, `hayro` PDF, `resvg` SVG, `tract-onnx`, PP-OCRv5 ONNX |
| **3** | `crates/zalo-rtc` | Engine gọi 1-1 ZRTC & gọi nhóm Zavi SFU, chọn thiết bị, `FrameHub` |
| **3** | `crates/zalo-engine` | Dịch vụ nghiệp vụ định kiểu, điều phối Sync-v2, bus sự kiện thời gian thực, wire mapper nội bộ |
| **3** | `crates/zaly-platform` | Tích hợp hệ điều hành: khay hệ thống, thông báo, huy hiệu dock/taskbar, âm thanh, tự khởi động, clipboard DIB, cập nhật tự động |
| **4** | `crates/zaly-state` | 10 store GPUI `Entity<T>` theo phạm vi, global `AppRegistry`, `actions`, `EventPump`, `MediaCache` |
| **5** | `crates/zaly-ui` | Hệ thống thiết kế GPUI (`design/`) và các giao diện tính năng theo lát cắt dọc (`features/`) |
| **6** | `apps/zaly-desktop` | Tệp nhị phân mỏng (`bin = "zaly"`), cờ CLI, `build.rs`, metadata đóng gói |
| **Tool** | `xtask/` | Công cụ tự động hóa thuần Rust (`verify`, `arch-audit`, `package-linux`, `package-macos-dmg`, `release-manifest`, `gen-branding`, `gen-updater-keys`) |

Xem chi tiết đồ thị phụ thuộc, mô hình đồng thời và bảo mật tại [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) và [ADR 0001](docs/adr/0001-workspace-architecture.md).

---

## Biên dịch & Kiểm thử

Tất cả tác vụ kiểm tra và đóng gói đều chạy bằng công cụ thuần Rust `cargo xtask`:

```bash
# Chạy ứng dụng ở chế độ phát triển
cargo run --bin zaly

# Cổng kiểm chứng bắt buộc toàn workspace
# (fmt, check, test --workspace -- --skip live, clippy -D warnings, arch-audit)
cargo xtask verify

# Biên dịch bản release tối ưu
cargo build --release --bin zaly

# Đóng gói các định dạng Linux (.deb, .rpm, .AppImage, .tar.gz) vào dist/
cargo xtask package-linux
```

Tham khảo danh sách thư viện phụ thuộc theo hệ điều hành, các cờ CLI (`--minimized`, `--autostart`, `--account`, `--add-account`, `--open-link`, `--lavapipe`, `--api-check`, `--api-watch`, `--self-test`, `--headless`), biến môi trường và hướng dẫn đóng gói tại [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md) và [docs/PACKAGING.md](docs/PACKAGING.md).

---

## Giấy phép, Bản quyền & Tài liệu liên quan

- **Bản quyền & Giấy phép:** Bản quyền © 2026 **Muối** (`zonprox`). Mã nguồn gốc trong kho lưu trữ này được cấp phép theo **GNU General Public License v3.0 (`GPL-3.0-only`)** — xem [LICENSE](LICENSE).
- **Điều khoản sử dụng học tập:** [TOS.md](TOS.md)
- **Chính sách nhãn hiệu & fork tuân thủ:** [TRADEMARK.md](TRADEMARK.md)
- **Chính sách bảo mật & báo lỗi:** [SECURITY.md](SECURITY.md)
- **Hướng dẫn đóng góp & Quy tắc ứng xử:** [CONTRIBUTING.md](CONTRIBUTING.md) · [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md)
- **Nhật ký thay đổi:** [CHANGELOG.md](CHANGELOG.md)
