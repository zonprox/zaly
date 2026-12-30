//! Early single-threaded process initialization (stdio log redirect, `SIGPIPE`, Vulkan ICD
//! selection, and glibc arena limits) plus file permission helpers.

#![allow(unsafe_code)]

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};

use ring::rand::{SecureRandom as _, SystemRandom};
use zalo_domain::config::ZalyAppConfig;

/// Maximum size of `<data_dir>/app.log` before rotating to `app.log.old` (2 MiB).
pub const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;

/// Rotate `log_path` to `<name>.log.old` if its size meets or exceeds `max_bytes`.
pub fn rotate_log_if_oversized(log_path: &Path, max_bytes: u64) {
    if let Ok(meta) = std::fs::metadata(log_path)
        && meta.len() >= max_bytes
    {
        let old_path = log_path.with_extension("log.old");
        let _ = std::fs::rename(log_path, old_path);
    }
}

const MAX_CRASH_MSG_BYTES: usize = 4 * 1024;
const MAX_CRASH_BACKTRACE_BYTES: usize = 64 * 1024;

/// Truncate `raw` to `max_bytes` on a UTF-8 char boundary and strip raw control/ANSI bytes
/// (preserving `\n` and `\t`) to prevent log forging or unbounded crash report expansion.
pub fn sanitize_crash_field(raw: &str, max_bytes: usize) -> String {
    let mut end = raw.len().min(max_bytes);
    while end > 0 && !raw.is_char_boundary(end) {
        end -= 1;
    }
    let truncated = end < raw.len();
    let mut out = String::with_capacity(end + if truncated { 16 } else { 0 });
    for ch in raw[..end].chars() {
        if ch == '\n' || ch == '\t' || !ch.is_control() {
            out.push(ch);
        } else {
            out.push('?');
        }
    }
    if truncated {
        out.push_str("…<truncated>");
    }
    out
}

/// Default UTC+7 offset used for Zaly diagnostic and crash log timestamps.
pub const DEFAULT_LOG_OFFSET: time::UtcOffset = time::macros::offset!(+7);

/// Format an [`time::OffsetDateTime`] in ISO-8601 with the default `+07:00` offset.
pub fn format_log_timestamp_at(dt: time::OffsetDateTime) -> String {
    let local = dt.to_offset(DEFAULT_LOG_OFFSET);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}+07:00",
        local.year(),
        local.month() as u8,
        local.day(),
        local.hour(),
        local.minute(),
        local.second(),
        local.millisecond(),
    )
}

/// Format the current wall-clock time in ISO-8601 with the default `+07:00` offset.
pub fn log_timestamp_now() -> String {
    format_log_timestamp_at(time::OffsetDateTime::now_utc())
}

/// Format a structured, privacy-safe panic crash report written to `crash.log` and `app.log`.
pub fn format_crash_report(
    timestamp: &str,
    app_version: &str,
    pid: u32,
    thread_name: &str,
    location: &str,
    message: &str,
    backtrace: &str,
) -> String {
    let safe_thread = sanitize_crash_field(thread_name, 128);
    let safe_location = sanitize_crash_field(location, 512);
    let safe_message = sanitize_crash_field(message, MAX_CRASH_MSG_BYTES);
    let safe_backtrace = sanitize_crash_field(backtrace, MAX_CRASH_BACKTRACE_BYTES);
    format!(
        "\n========================================================================\n\
         ZALY CRASH REPORT\n\
         timestamp     : {timestamp}\n\
         version       : v{app_version} ({}/{})\n\
         pid           : {pid}\n\
         thread        : {safe_thread}\n\
         location      : {safe_location}\n\
         message       : {safe_message}\n\
         backtrace:\n\
         {safe_backtrace}\n\
         ========================================================================\n",
        std::env::consts::OS,
        std::env::consts::ARCH,
    )
}

fn append_private_log_file(path: &Path, text: &str) {
    if let Ok(md) = fs::symlink_metadata(path)
        && (md.file_type().is_symlink() || !md.is_file())
    {
        return;
    }
    rotate_log_if_oversized(path, MAX_LOG_BYTES);
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    if let Ok(mut file) = opts.open(path) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = file.set_permissions(fs::Permissions::from_mode(0o600));
        }
        let _ = file.write_all(text.as_bytes());
        let _ = file.flush();
        let _ = file.sync_data();
    }
}

/// Persist `report` into `<data_dir>/crash.log` and `<data_dir>/app.log` (creating `data_dir`
/// if absent, rejecting symlinks, and enforcing private permissions on Unix).
pub fn write_crash_report_to_dir(data_dir: &Path, report: &str) {
    if let Ok(md) = fs::symlink_metadata(data_dir)
        && (md.file_type().is_symlink() || !md.is_dir())
    {
        return;
    }
    let _ = fs::create_dir_all(data_dir);
    if fs::symlink_metadata(data_dir).is_ok_and(|md| md.file_type().is_symlink() || !md.is_dir()) {
        return;
    }
    set_dir_mode_0700(data_dir);
    append_private_log_file(&crate::paths::crash_log_path(data_dir), report);
    append_private_log_file(&crate::paths::app_log_path(data_dir), report);
}

/// Human-readable label for common Windows NTSTATUS native crash codes.
pub fn windows_exception_name(code: u32) -> &'static str {
    match code {
        0xC000_0005 => "EXCEPTION_ACCESS_VIOLATION",
        0xC000_0006 => "EXCEPTION_IN_PAGE_ERROR",
        0xC000_001D => "EXCEPTION_ILLEGAL_INSTRUCTION",
        0xC000_0025 => "EXCEPTION_NONCONTINUABLE_EXCEPTION",
        0xC000_0026 => "EXCEPTION_INVALID_DISPOSITION",
        0xC000_008C => "EXCEPTION_ARRAY_BOUNDS_EXCEEDED",
        0xC000_0094 => "EXCEPTION_INT_DIVIDE_BY_ZERO",
        0xC000_0096 => "EXCEPTION_PRIV_INSTRUCTION",
        0xC000_00FD => "EXCEPTION_STACK_OVERFLOW",
        0xC000_0374 => "STATUS_HEAP_CORRUPTION",
        0xC000_0409 => "STATUS_STACK_BUFFER_OVERRUN",
        0x8000_0003 => "EXCEPTION_BREAKPOINT",
        _ => "EXCEPTION_UNKNOWN",
    }
}

/// Format a privacy-safe `<module_basename>+0x<RVA>` location from an OS module path and address.
pub fn format_module_location(module_path: &str, module_base: usize, fault_addr: usize) -> String {
    let base_name = module_path
        .rsplit(['\\', '/'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("<unknown>");
    let rva = fault_addr.saturating_sub(module_base);
    format!("{base_name}+0x{rva:X}")
}

/// Format a concise summary message for a Windows native SEH exception record.
pub fn format_windows_exception_message(
    code: u32,
    fault_addr: usize,
    module_loc: Option<&str>,
    access_info: Option<(usize, usize)>,
) -> String {
    let mut msg = format!(
        "Windows native SEH exception {} (0x{code:08X}) at 0x{fault_addr:016X}",
        windows_exception_name(code),
    );
    if let Some(loc) = module_loc {
        msg.push_str(&format!(" [{loc}]"));
    }
    if let Some((kind, target_addr)) = access_info {
        let op = match kind {
            0 => "read",
            1 => "write",
            8 => "DEP execute",
            _ => "access",
        };
        msg.push_str(&format!(" ({op} @ 0x{target_addr:016X})"));
    }
    msg
}

#[cfg(target_os = "windows")]
mod win_seh {
    use std::ffi::c_void;
    use std::path::PathBuf;
    use std::ptr;
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicBool, Ordering};

    use windows_sys::Win32::Foundation::HMODULE;
    use windows_sys::Win32::System::Diagnostics::Debug::{
        EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS, SetUnhandledExceptionFilter,
    };
    use windows_sys::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        GetModuleFileNameW, GetModuleHandleExW,
    };

    const STATUS_STACK_OVERFLOW: u32 = 0xC000_00FD;

    struct SehConfig {
        data_dir: PathBuf,
        app_version: &'static str,
    }

    static SEH_CONFIG: OnceLock<SehConfig> = OnceLock::new();
    static SEH_IN_PROGRESS: AtomicBool = AtomicBool::new(false);

    pub(super) fn install(data_dir: PathBuf, app_version: &'static str) {
        let _ = SEH_CONFIG.set(SehConfig {
            data_dir,
            app_version,
        });
        // SAFETY: `unhandled_exception_filter` matches `LPTOP_LEVEL_EXCEPTION_FILTER`, reads
        // OS-owned `EXCEPTION_POINTERS` defensively, guards against re-entry, and returns
        // `EXCEPTION_CONTINUE_SEARCH`.
        unsafe {
            let _ = SetUnhandledExceptionFilter(Some(unhandled_exception_filter));
        }
    }

    fn resolve_module_location(fault_addr: *const c_void) -> Option<String> {
        if fault_addr.is_null() {
            return None;
        }
        let mut hmod: HMODULE = ptr::null_mut();
        // SAFETY: `GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | UNCHANGED_REFCOUNT` resolves the
        // module containing `fault_addr` without altering module reference counts.
        let ok = unsafe {
            GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS
                    | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                fault_addr.cast::<u16>(),
                &mut hmod,
            )
        };
        if ok == 0 || hmod.is_null() {
            return None;
        }
        let mut buf = [0u16; 512];
        // SAFETY: `hmod` is a valid module handle and `buf` has capacity `buf.len()` UTF-16 units.
        let len = unsafe { GetModuleFileNameW(hmod, buf.as_mut_ptr(), buf.len() as u32) } as usize;
        if len == 0 {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..len.min(buf.len())]);
        Some(super::format_module_location(
            &full,
            hmod as usize,
            fault_addr as usize,
        ))
    }

    unsafe extern "system" fn unhandled_exception_filter(info: *const EXCEPTION_POINTERS) -> i32 {
        if SEH_IN_PROGRESS.swap(true, Ordering::SeqCst) {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        let Some(cfg) = SEH_CONFIG.get() else {
            SEH_IN_PROGRESS.store(false, Ordering::SeqCst);
            return EXCEPTION_CONTINUE_SEARCH;
        };

        let (code, fault_ptr, access_info) = if !info.is_null() {
            // SAFETY: Windows passes a valid `EXCEPTION_POINTERS` struct to the top-level filter.
            let record_ptr = unsafe { (*info).ExceptionRecord };
            if !record_ptr.is_null() {
                // SAFETY: `record_ptr` is non-null and owned by the OS exception dispatcher.
                let rec = unsafe { &*record_ptr };
                let code = rec.ExceptionCode as u32;
                let access =
                    if (code == 0xC000_0005 || code == 0xC000_0006) && rec.NumberParameters >= 2 {
                        Some((rec.ExceptionInformation[0], rec.ExceptionInformation[1]))
                    } else {
                        None
                    };
                (code, rec.ExceptionAddress.cast_const(), access)
            } else {
                (0, ptr::null(), None)
            }
        } else {
            (0, ptr::null(), None)
        };

        let module_loc = resolve_module_location(fault_ptr);
        let location = module_loc
            .clone()
            .unwrap_or_else(|| format!("0x{:016X}", fault_ptr as usize));
        let message = super::format_windows_exception_message(
            code,
            fault_ptr as usize,
            module_loc.as_deref(),
            access_info,
        );
        let thread_name = std::thread::current()
            .name()
            .unwrap_or("<unnamed>")
            .to_string();
        let backtrace = if code == STATUS_STACK_OVERFLOW {
            "<skipped backtrace on STATUS_STACK_OVERFLOW>".to_string()
        } else {
            std::backtrace::Backtrace::force_capture().to_string()
        };
        let report = super::format_crash_report(
            &super::log_timestamp_now(),
            cfg.app_version,
            std::process::id(),
            &thread_name,
            &location,
            &message,
            &backtrace,
        );
        super::write_crash_report_to_dir(&cfg.data_dir, &report);
        SEH_IN_PROGRESS.store(false, Ordering::SeqCst);
        EXCEPTION_CONTINUE_SEARCH
    }
}

/// Install a process-wide panic hook (and on Windows, a native SEH `SetUnhandledExceptionFilter`
/// crash handler) that records panics, native exceptions, and forced backtraces into
/// `<data_dir>/crash.log` and `<data_dir>/app.log` (especially critical on Windows GUI builds
/// where `stderr` is detached), then chains to the previous panic hook.
pub fn install_panic_hook(data_dir: Option<&Path>, app_version: &'static str) {
    let resolved_dir = data_dir
        .map(Path::to_path_buf)
        .or_else(|| crate::paths::default_data_dir().ok());
    #[cfg(target_os = "windows")]
    if let Some(ref dir) = resolved_dir {
        win_seh::install(dir.clone(), app_version);
    }
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(ref dir) = resolved_dir {
            let thread_name = std::thread::current()
                .name()
                .unwrap_or("<unnamed>")
                .to_string();
            let location = info
                .location()
                .map(|loc| format!("{}:{}:{}", loc.file(), loc.line(), loc.column()))
                .unwrap_or_else(|| "<unknown>".to_string());
            let message = if let Some(s) = info.payload().downcast_ref::<&str>() {
                (*s).to_string()
            } else if let Some(s) = info.payload().downcast_ref::<String>() {
                s.clone()
            } else {
                "<non-string panic payload>".to_string()
            };
            let bt = std::backtrace::Backtrace::force_capture();
            let report = format_crash_report(
                &log_timestamp_now(),
                app_version,
                std::process::id(),
                &thread_name,
                &location,
                &message,
                &bt.to_string(),
            );
            write_crash_report_to_dir(dir, &report);
        }
        prev(info);
    }));
}

/// Generate 128 bits of CSPRNG entropy encoded as 32 lowercase hex characters.
pub fn random_hex_128() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| "CSPRNG failure".to_string())?;
    let mut out = String::with_capacity(32);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    Ok(out)
}

/// Write `bytes` atomically using a CSPRNG-suffixed `create_new(true)` (`0o600` on Unix)
/// temporary file in the same directory, then rename onto `path`.
pub fn write_atomic_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|e| format!("create parent dir: {e}"))?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("zaly-file");
    let nonce = random_hex_128()?;
    let tmp = parent.join(format!(".{name}.{nonce}.tmp"));
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(&tmp)
        .map_err(|e| format!("create temp file: {e}"))?;
    if let Err(err) = file.write_all(bytes).and_then(|()| file.flush()) {
        drop(file);
        let _ = fs::remove_file(&tmp);
        return Err(format!("write temp file: {err}"));
    }
    drop(file);
    #[cfg(windows)]
    let _ = fs::remove_file(path);
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("rename temp file: {e}")
    })?;
    set_file_mode_0600(path);
    Ok(())
}

/// Return the current process effective UID on Unix.
#[cfg(unix)]
pub fn current_euid() -> u32 {
    // SAFETY: `libc::geteuid()` is thread-safe, takes no pointers, and never fails.
    unsafe { libc::geteuid() }
}

/// Verify that `dir` is an existing non-symlink directory owned by the current effective user
/// and enforce `0o700` permissions on Unix. Fails closed on symlinks, foreign ownership, or
/// permission errors.
pub fn verify_private_dir(dir: &Path) -> Result<(), String> {
    let md = fs::symlink_metadata(dir).map_err(|e| format!("stat {}: {e}", dir.display()))?;
    if md.file_type().is_symlink() || !md.is_dir() {
        return Err(format!(
            "refusing non-directory or symlink path: {}",
            dir.display()
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
        let euid = current_euid();
        if md.uid() != euid {
            return Err(format!(
                "directory {} is owned by uid {} (expected {})",
                dir.display(),
                md.uid(),
                euid
            ));
        }
        let mut perms = md.permissions();
        if perms.mode() & 0o777 != 0o700 {
            perms.set_mode(0o700);
            fs::set_permissions(dir, perms)
                .map_err(|e| format!("chmod 0700 {}: {e}", dir.display()))?;
        }
    }
    Ok(())
}

/// Create `data_dir` (if absent), verify EUID ownership and non-symlink status, and enforce
/// `0o700` permissions on `data_dir` and sensitive subdirectories (`accounts`, `updates`, `thumbs`).
pub fn harden_data_dir(data_dir: &Path) -> Result<(), String> {
    fs::create_dir_all(data_dir).map_err(|e| format!("create data dir: {e}"))?;
    verify_private_dir(data_dir)?;
    for sub in ["accounts", "updates", "thumbs"] {
        let p = data_dir.join(sub);
        if p.exists() {
            verify_private_dir(&p)?;
        }
    }
    Ok(())
}

/// Tighten single-file permissions to `0600` on Unix (no-op on non-Unix, never follows symlinks).
pub fn set_file_mode_0600(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(md) = std::fs::symlink_metadata(path)
            && !md.file_type().is_symlink()
            && md.is_file()
        {
            let mut perms = md.permissions();
            if perms.mode() & 0o777 != 0o600 {
                perms.set_mode(0o600);
                let _ = std::fs::set_permissions(path, perms);
            }
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Tighten directory permissions to `0700` on Unix (no-op on non-Unix, never follows symlinks).
pub fn set_dir_mode_0700(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(md) = std::fs::symlink_metadata(path)
            && !md.file_type().is_symlink()
            && md.is_dir()
        {
            let mut perms = md.permissions();
            if perms.mode() & 0o777 != 0o700 {
                perms.set_mode(0o700);
                let _ = std::fs::set_permissions(path, perms);
            }
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

fn sanitize_temp_token(raw: &str, fallback: &str) -> String {
    let clean: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(40)
        .collect();
    if clean.is_empty() {
        fallback.to_string()
    } else {
        clean
    }
}

/// Create a new CSPRNG-named private temporary directory (`0o700` on Unix, verified EUID-owned).
pub fn create_private_temp_dir(prefix: &str) -> Result<PathBuf, String> {
    let safe_prefix = sanitize_temp_token(prefix, "zaly-tmp");
    let nonce = random_hex_128()?;
    let dir = std::env::temp_dir().join(format!("{safe_prefix}-{nonce}"));

    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(|e| format!("create private temp dir {}: {e}", dir.display()))?;
    }
    #[cfg(not(unix))]
    {
        fs::create_dir(&dir)
            .map_err(|e| format!("create private temp dir {}: {e}", dir.display()))?;
    }
    verify_private_dir(&dir)?;
    Ok(dir)
}

fn ensure_private_temp_root(prefix: &str) -> Result<PathBuf, String> {
    #[cfg(unix)]
    let root_name = format!("zaly-private-{}", current_euid());
    #[cfg(not(unix))]
    let root_name = format!("zaly-private-{}", std::process::id());

    let candidate = std::env::temp_dir().join(root_name);
    if !candidate.exists() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;
            let _ = fs::DirBuilder::new().mode(0o700).create(&candidate);
        }
        #[cfg(not(unix))]
        {
            let _ = fs::create_dir(&candidate);
        }
    }
    if verify_private_dir(&candidate).is_ok() {
        return Ok(candidate);
    }
    // Fail safe if the shared base name was tampered with: isolate in a fresh CSPRNG 0700 dir.
    create_private_temp_dir(prefix)
}

/// Create a private CSPRNG-named temporary file (`create_new(true)` + `0o600` on Unix) inside
/// a verified `0o700` private temporary directory.
pub fn create_private_temp_file(prefix: &str, ext: &str) -> Result<(PathBuf, fs::File), String> {
    let safe_prefix = sanitize_temp_token(prefix, "zaly-file");
    let safe_ext = sanitize_temp_token(ext.trim_start_matches('.'), "");
    let dir = ensure_private_temp_root(&safe_prefix)?;
    let nonce = random_hex_128()?;
    let filename = if safe_ext.is_empty() {
        format!("{safe_prefix}-{nonce}")
    } else {
        format!("{safe_prefix}-{nonce}.{safe_ext}")
    };
    let path = dir.join(filename);
    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let file = opts
        .open(&path)
        .map_err(|e| format!("create private temp file {}: {e}", path.display()))?;
    set_file_mode_0600(&path);
    Ok((path, file))
}

#[cfg(any(target_os = "linux", all(test, unix)))]
pub(crate) fn select_vulkan_icd_files_in(
    dirs: &[&Path],
    vendor_hex: Option<&str>,
    lavapipe: bool,
) -> Vec<String> {
    if lavapipe {
        let mut lvp = Vec::new();
        for dir in dirs {
            let Ok(rd) = std::fs::read_dir(dir) else {
                continue;
            };
            for ent in rd.flatten() {
                let p = ent.path();
                if p.extension().and_then(|e| e.to_str()) != Some("json") {
                    continue;
                }
                let Some(fname) = p.file_name().and_then(|f| f.to_str()) else {
                    continue;
                };
                if fname.to_ascii_lowercase().starts_with("lvp_icd") {
                    lvp.push(p.to_string_lossy().to_string());
                }
            }
        }
        lvp.sort();
        return lvp;
    }

    let preferred_prefixes: &[&str] = match vendor_hex.unwrap_or("") {
        "0x8086" => &["intel_icd", "intel_hasvk_icd"],
        "0x1002" => &["radeon_icd", "amd_icd"],
        "0x10de" => &["nvidia_icd", "nouveau_icd"],
        _ => &[],
    };
    let mut matched = Vec::new();
    let mut non_lvp = Vec::new();
    for dir in dirs {
        let Ok(rd) = std::fs::read_dir(dir) else {
            continue;
        };
        for ent in rd.flatten() {
            let p = ent.path();
            if p.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Some(fname) = p.file_name().and_then(|f| f.to_str()) else {
                continue;
            };
            let low = fname.to_ascii_lowercase();
            if low.starts_with("lvp_icd") {
                continue;
            }
            let s = p.to_string_lossy().to_string();
            if preferred_prefixes.iter().any(|pref| low.starts_with(pref)) {
                matched.push(s.clone());
            }
            non_lvp.push(s);
        }
    }
    if !matched.is_empty() {
        matched
    } else {
        non_lvp
    }
}

/// On Linux, configure Vulkan ICD selection before initializing GPUI/Vulkan:
/// - When `app_config.lavapipe` (`--lavapipe` / `ZALY_LAVAPIPE=1`) is set, select `lvp_icd*.json`
///   and enable `LIBGL_ALWAYS_SOFTWARE=1` (logging an explicit diagnostic if missing).
/// - Otherwise, if a hardware GPU (`/dev/dri/renderD128`) and matching ICD are present, set
///   `VK_DRIVER_FILES` excluding `lvp_icd` so `wgpu` does not wastefully load `libLLVM.so`.
///
/// Must be called while the process is still single-threaded before Tokio/GPUI/Vulkan start.
#[cfg(target_os = "linux")]
pub fn configure_hardware_vulkan_icd(app_config: &ZalyAppConfig) {
    if app_config.self_test || app_config.headless {
        return;
    }
    let icd_dirs = [
        Path::new("/etc/vulkan/icd.d"),
        Path::new("/usr/share/vulkan/icd.d"),
    ];
    if app_config.lavapipe {
        let chosen = select_vulkan_icd_files_in(&icd_dirs, None, true);
        // SAFETY: Called single-threaded at the very start of `main()` before initializing
        // Tokio, GPUI, or Vulkan worker threads.
        unsafe {
            std::env::set_var("LIBGL_ALWAYS_SOFTWARE", "1");
            if !chosen.is_empty() {
                std::env::set_var("VK_DRIVER_FILES", chosen.join(":"));
            } else {
                eprintln!(
                    "[zaly] --lavapipe enabled, but no lvp_icd*.json found in /etc/vulkan/icd.d or /usr/share/vulkan/icd.d; set LIBGL_ALWAYS_SOFTWARE=1"
                );
            }
        }
        return;
    }

    if std::env::var_os("VK_DRIVER_FILES").is_some()
        || std::env::var_os("VK_ICD_FILENAMES").is_some()
        || !Path::new("/dev/dri/renderD128").exists()
    {
        return;
    }
    let vendor = std::fs::read_to_string("/sys/class/drm/renderD128/device/vendor")
        .ok()
        .map(|s| s.trim().to_ascii_lowercase());
    let chosen = select_vulkan_icd_files_in(&icd_dirs, vendor.as_deref(), false);
    if !chosen.is_empty() {
        let joined = chosen.join(":");
        // SAFETY: Called single-threaded at the very start of `main()` before initializing
        // Tokio, GPUI, or Vulkan worker threads.
        unsafe {
            std::env::set_var("VK_DRIVER_FILES", joined);
        }
    }
}

/// Ignore `SIGPIPE` and redirect `stdout`/`stderr` to a safe rotating log file
/// (`<data_dir>/app.log`, rotated at >= 2 MiB, fallback `/dev/null`).
/// Prevents `EIO`/`EPIPE` from causing `eprintln!` panics when the parent terminal or PTY closes.
#[cfg(unix)]
pub fn configure_safe_stdio_log(app_config: &ZalyAppConfig, data_dir: Option<&Path>) {
    use std::io::Write as _;
    use std::os::unix::io::AsRawFd as _;

    // SAFETY: `libc::signal(SIGPIPE, SIG_IGN)` sets process-wide signal disposition before
    // spawning background threads.
    unsafe {
        let _ = libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }

    if app_config.stderr_log || app_config.self_test || app_config.headless {
        return;
    }

    let resolved_dir = data_dir
        .map(Path::to_path_buf)
        .or_else(|| crate::paths::default_data_dir().ok());

    let target_file = resolved_dir
        .and_then(|dir| {
            let _ = std::fs::create_dir_all(&dir);
            set_dir_mode_0700(&dir);
            let log_path = crate::paths::app_log_path(&dir);
            rotate_log_if_oversized(&log_path, MAX_LOG_BYTES);
            let opened = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&log_path)
                .ok();
            if opened.is_some() {
                set_file_mode_0600(&log_path);
            }
            opened
        })
        .or_else(|| {
            std::fs::OpenOptions::new()
                .write(true)
                .open("/dev/null")
                .ok()
        });

    if let Some(mut file) = target_file {
        let _ = writeln!(file, "\n--- zaly start pid={} ---", std::process::id());
        let fd = file.as_raw_fd();
        // SAFETY: `fd` is an open, valid file descriptor kept alive until `dup2` completes
        // duplicating it onto stdout (1) and stderr (2).
        unsafe {
            let _ = libc::dup2(fd, 1);
            let _ = libc::dup2(fd, 2);
        }
    }
}

/// Perform all single-threaded early process setup:
/// - Disable THP / large OS pages on `mimalloc` and Linux (`PR_SET_THP_DISABLE`).
/// - Ignore `SIGPIPE` and redirect stdio to rotating `app.log` on Unix (unless `ZALY_STDERR=1`).
/// - Select hardware Vulkan ICD on Linux (`VK_DRIVER_FILES`).
/// - Constrain glibc allocator arenas on Linux gnu (`mallopt`).
pub fn init_process_early(app_config: &ZalyAppConfig) {
    init_process_early_with(app_config, None);
}

/// Variant of [`init_process_early`] accepting an explicit data directory for stdio log placement.
pub fn init_process_early_with(app_config: &ZalyAppConfig, data_dir: Option<&Path>) {
    crate::memory::disable_thp_and_tune_allocator();

    #[cfg(unix)]
    configure_safe_stdio_log(app_config, data_dir);
    #[cfg(not(unix))]
    let _ = (app_config, data_dir);

    #[cfg(target_os = "linux")]
    configure_hardware_vulkan_icd(app_config);

    crate::memory::constrain_glibc_arenas();
}

#[cfg(test)]
#[path = "process_tests.rs"]
mod tests;
