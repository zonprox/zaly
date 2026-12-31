//! Background Tokio runtime pool, session-guarded task spawner, clipboard helpers,
//! native file dialogs, OS launcher utilities, and memory trim wrappers.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{App, AsyncApp, Entity};

pub use zalo_domain::model::settings::DisplayInfo;

use crate::stores::SessionStore;

static TOKIO_RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

/// Shared multi-threaded Tokio runtime for all `zalo-engine` / HTTP / SQLite / Call commands.
pub fn tokio_rt() -> &'static tokio::runtime::Runtime {
    TOKIO_RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .max_blocking_threads(6)
            .thread_keep_alive(std::time::Duration::from_secs(10))
            .enable_all()
            .build()
            .expect("failed to initialize Tokio runtime")
    })
}

/// Spawn a future on the shared Tokio pool (never blocks the GPUI UI thread).
pub fn spawn_bg<F>(fut: F) -> tokio::task::JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    tokio_rt().spawn(fut)
}

/// Snapshot of `(session_gen, owner_uid)` captured before dispatching a background task.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionSnapshotGuard {
    pub session_gen: u64,
    pub owner_uid: String,
}

impl SessionSnapshotGuard {
    pub fn from_store(store: &SessionStore) -> Self {
        Self {
            session_gen: store.session_gen,
            owner_uid: store.effective_uid().to_string(),
        }
    }

    pub fn is_valid(&self, store: &SessionStore) -> bool {
        let expected_uid = if self.owner_uid.is_empty() {
            None
        } else {
            Some(self.owner_uid.as_str())
        };
        store.matches_guard(self.session_gen, expected_uid)
    }
}

/// Run `bg_fut` on Tokio and apply the result on GPUI only if `session_gen` and `owner_uid` still match.
pub fn spawn_session_task<T, F, A>(
    session_store: Entity<SessionStore>,
    bg_fut: F,
    apply: A,
    cx: &mut App,
) where
    T: Send + 'static,
    F: Future<Output = T> + Send + 'static,
    A: FnOnce(T, &mut App) + 'static,
{
    let guard = SessionSnapshotGuard::from_store(session_store.read(cx));
    cx.spawn(async move |cx: &mut AsyncApp| {
        let Ok(res) = spawn_bg(bg_fut).await else {
            return;
        };
        cx.update(|cx| {
            if guard.is_valid(session_store.read(cx)) {
                apply(res, cx);
            }
        });
    })
    .detach();
}

/// Current Unix timestamp in milliseconds.
pub fn unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Return freed C-heap pages (libsqlite3/Mesa/Vulkan) back to the OS, at most once per `min_interval_secs`.
pub fn trim_c_heap_throttled(min_interval_secs: u64) {
    zaly_platform::memory::trim_c_heap_throttled(min_interval_secs);
}

const MAX_CLIPBOARD_BYTES: usize = 24 * 1024 * 1024;
#[cfg(target_os = "linux")]
const MAX_CLIPBOARD_HTML_BYTES: usize = 2 * 1024 * 1024;
const MAX_CLIPBOARD_IMAGE_PIXELS: usize = 32_000_000;
#[cfg(target_os = "linux")]
const CLIPBOARD_CMD_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(1200);

/// Instance-owned persistent clipboard handle for platforms where clipboard ownership
/// must stay alive in-process after setting image data.
#[derive(Clone, Default)]
pub struct ClipboardSlot {
    inner: Arc<Mutex<Option<arboard::Clipboard>>>,
}

impl std::fmt::Debug for ClipboardSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClipboardSlot").finish_non_exhaustive()
    }
}

impl ClipboardSlot {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_image(&self, width: usize, height: usize, rgba: Vec<u8>) -> bool {
        let Ok(mut g) = self.inner.lock() else {
            return false;
        };
        if g.is_none() {
            *g = arboard::Clipboard::new().ok();
        }
        let Some(cb) = g.as_mut() else {
            return false;
        };
        let img_data = arboard::ImageData {
            width,
            height,
            bytes: std::borrow::Cow::Owned(rgba),
        };
        cb.set_image(img_data).is_ok()
    }

    /// Clear any in-process clipboard ownership and drop the underlying handle (logout / lock).
    pub fn clear(&self) {
        if let Ok(mut g) = self.inner.lock() {
            if let Some(cb) = g.as_mut() {
                let _ = cb.clear();
            }
            *g = None;
        }
    }
}

pub fn copy_to_clipboard(text: &str) -> bool {
    #[cfg(target_os = "linux")]
    {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let on_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
        let candidates: &[(&str, &[&str])] = if on_wayland {
            &[
                ("wl-copy", &[][..]),
                ("xclip", &["-selection", "clipboard"][..]),
                ("xsel", &["--clipboard", "--input"][..]),
            ]
        } else {
            &[
                ("xclip", &["-selection", "clipboard"][..]),
                ("xsel", &["--clipboard", "--input"][..]),
                ("wl-copy", &[][..]),
            ]
        };
        for &(bin, args) in candidates {
            if let Ok(mut child) = Command::new(bin)
                .args(args)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                let owned = text.to_string();
                std::thread::spawn(move || {
                    if let Some(mut stdin) = child.stdin.take() {
                        let _ = stdin.write_all(owned.as_bytes());
                    }
                    let _ = child.wait();
                });
                return true;
            }
        }
    }
    if let Ok(mut cb) = arboard::Clipboard::new()
        && cb.set_text(text.to_string()).is_ok()
    {
        return true;
    }
    false
}

/// Copy plain text to the system clipboard, preferring persistent Wayland `wl-copy` when
/// available and falling back seamlessly to GPUI's native `wl_data_device` clipboard.
pub fn copy_to_clipboard_with_cx(text: &str, cx: &mut App) -> bool {
    if copy_to_clipboard(text) {
        return true;
    }
    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.to_string()));
    true
}

/// Write an image (`image/png` + RGBA) to the system clipboard, preferring persistent `wl-copy`
/// on Linux Wayland and falling back to GPUI's native `wl_data_device` clipboard when unavailable.
pub fn copy_image_to_clipboard_with_cx(
    png_bytes: &[u8],
    width: usize,
    height: usize,
    rgba: Vec<u8>,
    clipboard_slot: Option<&ClipboardSlot>,
    cx: &mut App,
) -> bool {
    if copy_image_to_clipboard(png_bytes, width, height, rgba, clipboard_slot) {
        return true;
    }
    let img = gpui::Image::from_bytes(gpui::ImageFormat::Png, png_bytes.to_vec());
    cx.write_to_clipboard(gpui::ClipboardItem::new_image(&img));
    true
}

/// Write an image (`image/png` + RGBA) to the system clipboard for pasting into other apps.
pub fn copy_image_to_clipboard(
    png_bytes: &[u8],
    width: usize,
    height: usize,
    rgba: Vec<u8>,
    clipboard_slot: Option<&ClipboardSlot>,
) -> bool {
    #[cfg(target_os = "linux")]
    {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let on_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
        let candidates: &[(&str, &[&str])] = if on_wayland {
            &[
                ("wl-copy", &["--type", "image/png"]),
                (
                    "xclip",
                    &["-selection", "clipboard", "-t", "image/png", "-i"],
                ),
            ]
        } else {
            &[
                (
                    "xclip",
                    &["-selection", "clipboard", "-t", "image/png", "-i"],
                ),
                ("wl-copy", &["--type", "image/png"]),
            ]
        };
        for &(bin, args) in candidates {
            if let Ok(mut child) = Command::new(bin)
                .args(args)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                let data = png_bytes.to_vec();
                std::thread::spawn(move || {
                    if let Some(mut stdin) = child.stdin.take() {
                        let _ = stdin.write_all(&data);
                    }
                    let _ = child.wait();
                });
                return true;
            }
        }
    }

    #[cfg(not(target_os = "linux"))]
    let _ = png_bytes;

    if let Some(slot) = clipboard_slot {
        return slot.set_image(width, height, rgba);
    }
    ClipboardSlot::new().set_image(width, height, rgba)
}

pub fn write_private_paste_image(bytes: &[u8], ext: &str) -> Option<PathBuf> {
    use std::io::Write as _;
    let safe_ext = match ext.trim().to_ascii_lowercase().as_str() {
        "gif" => "gif",
        "jpg" | "jpeg" => "jpg",
        "webp" => "webp",
        "bmp" => "bmp",
        _ => "png",
    };
    if bytes.is_empty() || bytes.len() > MAX_CLIPBOARD_BYTES {
        return None;
    }
    let (path, mut file) =
        zaly_platform::process::create_private_temp_file("zaly-paste", safe_ext).ok()?;
    if file.write_all(bytes).is_ok() {
        Some(path)
    } else {
        drop(file);
        let _ = std::fs::remove_file(&path);
        None
    }
}

fn write_private_paste_png(bytes: &[u8]) -> Option<PathBuf> {
    write_private_paste_image(bytes, "png")
}

fn encode_rgba_to_private_paste_png(w: u32, h: u32, rgba: Vec<u8>) -> Option<PathBuf> {
    let width = usize::try_from(w).ok()?;
    let height = usize::try_from(h).ok()?;
    if width == 0 || height == 0 || width.checked_mul(height)? > MAX_CLIPBOARD_IMAGE_PIXELS {
        return None;
    }
    let img = image::RgbaImage::from_raw(w, h, rgba)?;
    let mut png_bytes = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut png_bytes);
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut cursor, image::ImageFormat::Png)
        .ok()?;
    if png_bytes.len() > MAX_CLIPBOARD_BYTES {
        return None;
    }
    write_private_paste_png(&png_bytes)
}

pub fn is_managed_paste_temp_file(path: &Path) -> bool {
    let valid_name = path.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
        n.starts_with("zaly-paste-")
            && (n.ends_with(".png")
                || n.ends_with(".gif")
                || n.ends_with(".jpg")
                || n.ends_with(".webp")
                || n.ends_with(".bmp"))
    });
    let valid_parent = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with("zaly-private-") || n.starts_with("zaly-paste-"));
    valid_name && valid_parent
}

pub fn cleanup_paste_temp_files_bg(paths: Vec<PathBuf>) {
    let managed: Vec<PathBuf> = paths
        .into_iter()
        .filter(|p| is_managed_paste_temp_file(p))
        .collect();
    if managed.is_empty() {
        return;
    }
    spawn_bg(async move {
        let _ = tokio::task::spawn_blocking(move || {
            for p in managed {
                let _ = std::fs::remove_file(p);
            }
        })
        .await;
    });
}

#[cfg(target_os = "linux")]
fn run_command_bounded(
    bin: &str,
    args: &[&str],
    max_bytes: usize,
    timeout: std::time::Duration,
) -> Option<Vec<u8>> {
    use std::io::Read as _;
    use std::process::{Command, Stdio};

    let mut child = Command::new(bin)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let limit = max_bytes.saturating_add(1) as u64;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.take(limit).read_to_end(&mut buf);
        buf
    });
    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let status = status?;
    let buf = reader.join().ok()?;
    if !status.success() || buf.len() > max_bytes {
        return None;
    }
    Some(buf)
}

#[cfg(target_os = "linux")]
fn read_linux_clipboard_from_tool(
    types_str: &str,
    fetch_target: impl Fn(&str, usize) -> Option<Vec<u8>>,
) -> Option<Vec<String>> {
    if types_str.lines().any(|l| l.trim() == "text/uri-list")
        && let Some(uri_bytes) = fetch_target("text/uri-list", 256 * 1024)
    {
        let paths = parse_uri_list(&String::from_utf8_lossy(&uri_bytes));
        if !paths.is_empty() {
            return Some(paths);
        }
    }
    for (mime, ext) in [
        ("image/gif", "gif"),
        ("image/webp", "webp"),
        ("image/png", "png"),
        ("image/jpeg", "jpg"),
    ] {
        if types_str.lines().any(|l| l.trim() == mime)
            && let Some(img_bytes) = fetch_target(mime, MAX_CLIPBOARD_BYTES)
            && !img_bytes.is_empty()
            && let Some(path) = write_private_paste_image(&img_bytes, ext)
        {
            return Some(vec![path.to_string_lossy().into_owned()]);
        }
    }
    None
}

/// Read an image or file list from the clipboard (supports Wayland `wl-paste`, X11 `xclip`, and `arboard`),
/// preserving animated GIF bytes whenever `image/gif` is offered by the clipboard.
pub fn read_clipboard_media() -> Option<Vec<String>> {
    #[cfg(target_os = "linux")]
    {
        let on_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
        if on_wayland {
            if let Some(types_bytes) = run_command_bounded(
                "wl-paste",
                &["--list-types"],
                64 * 1024,
                CLIPBOARD_CMD_TIMEOUT,
            ) {
                let types = String::from_utf8_lossy(&types_bytes);
                if let Some(found) = read_linux_clipboard_from_tool(&types, |mime, cap| {
                    run_command_bounded("wl-paste", &["--type", mime], cap, CLIPBOARD_CMD_TIMEOUT)
                }) {
                    return Some(found);
                }
            }
        } else if let Some(targets_bytes) = run_command_bounded(
            "xclip",
            &["-selection", "clipboard", "-t", "TARGETS", "-o"],
            64 * 1024,
            CLIPBOARD_CMD_TIMEOUT,
        ) {
            let targets = String::from_utf8_lossy(&targets_bytes);
            if let Some(found) = read_linux_clipboard_from_tool(&targets, |mime, cap| {
                run_command_bounded(
                    "xclip",
                    &["-selection", "clipboard", "-t", mime, "-o"],
                    cap,
                    CLIPBOARD_CMD_TIMEOUT,
                )
            }) {
                return Some(found);
            }
        }
    }
    if let Ok(mut cb) = arboard::Clipboard::new()
        && let Ok(img) = cb.get_image()
        && let Ok(w) = u32::try_from(img.width)
        && let Ok(h) = u32::try_from(img.height)
        && let Some(path) = encode_rgba_to_private_paste_png(w, h, img.bytes.into_owned())
    {
        return Some(vec![path.to_string_lossy().into_owned()]);
    }
    #[cfg(target_os = "windows")]
    if let Some((w, h, rgba)) = zaly_platform::clipboard::read_clipboard_image_rgba()
        && let Some(path) = encode_rgba_to_private_paste_png(w, h, rgba)
    {
        return Some(vec![path.to_string_lossy().into_owned()]);
    }
    None
}

/// Offload clipboard media reading and PNG encoding onto Tokio's blocking pool.
pub async fn read_clipboard_media_async() -> Option<Vec<String>> {
    tokio::task::spawn_blocking(read_clipboard_media)
        .await
        .ok()
        .flatten()
}

/// Read formatted HTML (`text/html`) from the system clipboard with bounded stdout and timeout.
pub fn read_clipboard_html() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let on_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
        if on_wayland
            && let Some(types_bytes) = run_command_bounded(
                "wl-paste",
                &["--list-types"],
                64 * 1024,
                CLIPBOARD_CMD_TIMEOUT,
            )
        {
            let types = String::from_utf8_lossy(&types_bytes);
            let html_mime = types
                .lines()
                .map(str::trim)
                .find(|t| *t == "text/html" || t.starts_with("text/html;"));
            if let Some(mime) = html_mime
                && let Some(html_bytes) = run_command_bounded(
                    "wl-paste",
                    &["--no-newline", "--type", mime],
                    MAX_CLIPBOARD_HTML_BYTES,
                    CLIPBOARD_CMD_TIMEOUT,
                )
                && !html_bytes.is_empty()
            {
                let s = String::from_utf8_lossy(&html_bytes).into_owned();
                if !s.trim().is_empty() {
                    return Some(s);
                }
            }
        }
        if let Some(html_bytes) = run_command_bounded(
            "xclip",
            &["-selection", "clipboard", "-o", "-t", "text/html"],
            MAX_CLIPBOARD_HTML_BYTES,
            CLIPBOARD_CMD_TIMEOUT,
        ) && !html_bytes.is_empty()
        {
            let s = String::from_utf8_lossy(&html_bytes).into_owned();
            if !s.trim().is_empty() {
                return Some(s);
            }
        }
    }
    None
}

pub fn parse_uri_list(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let s = line.trim();
        if s.is_empty() || s.starts_with('#') {
            continue;
        }
        if let Some(rest) = s.strip_prefix("file://") {
            let decoded = percent_decode_path(rest);
            if Path::new(&decoded).exists() {
                out.push(decoded);
            }
        }
    }
    out
}

pub fn percent_decode_path(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(s) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(v) = u8::from_str_radix(s, 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn is_image_path(path: &str) -> bool {
    let low = path.to_ascii_lowercase();
    [
        ".png", ".jpg", ".jpeg", ".webp", ".gif", ".bmp", ".heic", ".avif",
    ]
    .iter()
    .any(|ext| low.ends_with(ext))
}

pub async fn pick_files_native(title: &str, images_only: bool, multiple: bool) -> Vec<String> {
    let mut dlg = rfd::AsyncFileDialog::new().set_title(title);
    if images_only {
        dlg = dlg.add_filter(
            "Images",
            &["png", "jpg", "jpeg", "webp", "gif", "bmp", "avif"],
        );
    }
    if multiple {
        dlg.pick_files()
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|f| f.path().to_string_lossy().into_owned())
            .collect()
    } else {
        dlg.pick_file()
            .await
            .map(|f| vec![f.path().to_string_lossy().into_owned()])
            .unwrap_or_default()
    }
}

pub async fn pick_font_file_native(title: &str) -> Option<String> {
    rfd::AsyncFileDialog::new()
        .set_title(title)
        .add_filter("Fonts", &["ttf", "otf"])
        .pick_file()
        .await
        .map(|f| f.path().to_string_lossy().into_owned())
}

pub use crate::runtime_shell::{
    is_dangerous_executable_ext, is_openable_local, is_regular_non_symlink_file, open_external,
    open_local, open_or_create_local_dir, pick_folder_native, reveal_in_folder,
    sanitize_dialog_filename, save_file_dialog_native,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_snapshot_guard_validates_gen_and_uid() {
        let mut store = SessionStore::new(4);
        store.logged_in = true;
        store.my_uid = "999".into();

        let guard = SessionSnapshotGuard::from_store(&store);
        assert!(guard.is_valid(&store));

        store.my_uid = "888".into();
        assert!(!guard.is_valid(&store));

        store.my_uid = "999".into();
        store.session_gen = 5;
        assert!(!guard.is_valid(&store));

        store.session_gen = 4;
        store.logged_in = false;
        assert!(!guard.is_valid(&store));
    }

    #[test]
    fn percent_decode_and_image_ext_checks() {
        assert_eq!(percent_decode_path("/tmp/a%20b%231.png"), "/tmp/a b#1.png");
        assert!(is_image_path("/tmp/photo.WEBP"));
        assert!(!is_image_path("/tmp/report.pdf"));
    }

    #[test]
    fn parse_uri_list_filters_comments_and_missing_files() {
        let tmp = std::env::temp_dir().join(format!("zaly-uri-test-{}.txt", std::process::id()));
        std::fs::write(&tmp, b"ok").unwrap();
        let raw = format!(
            "# comment\nfile://{}\nfile:///definitely/missing/zaly-file.png\n",
            tmp.display()
        );
        let parsed = parse_uri_list(&raw);
        assert_eq!(parsed, vec![tmp.to_string_lossy().into_owned()]);
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn private_paste_path_uses_unpredictable_name_and_private_dir() {
        let p1 = write_private_paste_png(b"\x89PNG\r\n\x1a\n").expect("paste path 1");
        let p2 = write_private_paste_png(b"\x89PNG\r\n\x1a\n").expect("paste path 2");
        assert_ne!(p1, p2);
        assert!(p1.parent().unwrap().is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let dir_mode = std::fs::metadata(p1.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700);
            let file_mode = std::fs::metadata(&p1).unwrap().permissions().mode() & 0o777;
            assert_eq!(file_mode, 0o600);
        }
        let _ = std::fs::remove_file(&p1);
        let _ = std::fs::remove_file(&p2);
    }

    #[test]
    fn encode_rgba_to_private_paste_png_validates_bounds_and_writes_png() {
        assert!(encode_rgba_to_private_paste_png(0, 4, vec![]).is_none());
        assert!(encode_rgba_to_private_paste_png(10_000, 10_000, vec![]).is_none());
        assert!(encode_rgba_to_private_paste_png(2, 2, vec![0; 4]).is_none());

        let rgba = vec![
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ];
        let p = encode_rgba_to_private_paste_png(2, 2, rgba).expect("valid 2x2 png");
        let bytes = std::fs::read(&p).expect("written png readable");
        assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        let _ = std::fs::remove_file(&p);
    }
}
