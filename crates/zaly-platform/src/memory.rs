//! Allocator memory compaction and OS working-set trimming (`mimalloc` + `malloc_trim` / `SetProcessWorkingSetSize`).

#![allow(unsafe_code)]

use std::sync::atomic::{AtomicI64, Ordering};

// Ensure `libmimalloc-sys` is linked so `mi_collect` resolves in standalone `zaly-platform` tests.
use mimalloc as _;
use zalo_domain::ports::platform::MemoryTrimPort;

static LAST_MALLOC_TRIM_SECS: AtomicI64 = AtomicI64::new(0);

#[cfg(target_os = "windows")]
fn trim_windows_working_set() {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};

    // SAFETY: `GetCurrentProcess()` returns a pseudo-handle to the current process, and passing
    // `(usize::MAX, usize::MAX)` (`(SIZE_T)-1`) to `SetProcessWorkingSetSize` asks the Windows
    // memory manager to trim as many unused pages from the working set as possible.
    unsafe {
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

/// Instruct `mimalloc` (Rust) and OS/C heap allocators (`glibc` on Linux, working set on Windows)
/// to immediately return free RAM pages back to the OS.
pub fn purge_allocator_memory() {
    // SAFETY: `mi_collect(true)` is provided by the linked `mimalloc` allocator (`libmimalloc-sys`)
    // and is thread-safe to invoke with a boolean force flag.
    unsafe {
        unsafe extern "C" {
            fn mi_collect(force: bool);
        }
        mi_collect(true);
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: `malloc_trim(0)` is a standard thread-safe glibc extension returning unused heap
    // pages to the kernel; its return value is purely informational (`1` trimmed, `0` unchanged).
    unsafe {
        let _ = libc::malloc_trim(0);
    }
    #[cfg(target_os = "windows")]
    trim_windows_working_set();
}

/// Return freed C-heap / working-set pages back to the OS, at most once per `min_interval_secs`.
pub fn trim_c_heap_throttled(min_interval_secs: u64) {
    #[cfg(any(all(target_os = "linux", target_env = "gnu"), target_os = "windows"))]
    {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let prev = LAST_MALLOC_TRIM_SECS.load(Ordering::Relaxed);
        if now.saturating_sub(prev) < min_interval_secs as i64 {
            return;
        }
        if LAST_MALLOC_TRIM_SECS
            .compare_exchange(prev, now, Ordering::SeqCst, Ordering::Relaxed)
            .is_ok()
        {
            #[cfg(all(target_os = "linux", target_env = "gnu"))]
            // SAFETY: `malloc_trim(0)` is a thread-safe glibc heap-trim call.
            unsafe {
                let _ = libc::malloc_trim(0);
            }
            #[cfg(target_os = "windows")]
            trim_windows_working_set();
        }
    }
    #[cfg(not(any(all(target_os = "linux", target_env = "gnu"), target_os = "windows")))]
    {
        let _ = min_interval_secs;
        let _ = LAST_MALLOC_TRIM_SECS.load(Ordering::Relaxed);
    }
}

/// Disable Transparent Huge Pages (THP) and large OS pages in `mimalloc` (and via Linux
/// `prctl(PR_SET_THP_DISABLE)`) to prevent 2 MiB anonymous page bloat in idle RSS.
/// Must run single-threaded at process startup before spawning worker threads.
pub fn disable_thp_and_tune_allocator() {
    const MI_OPTION_ALLOW_LARGE_OS_PAGES: core::ffi::c_int = 6;
    const MI_OPTION_ALLOW_THP: core::ffi::c_int = 43;

    // SAFETY: `mi_option_disable` is exported by `libmimalloc-sys` (mimalloc 3.7) and accepts
    // valid `mi_option_t` enum discriminants (`6 = mi_option_allow_large_os_pages`,
    // `43 = mi_option_allow_thp`).
    unsafe {
        unsafe extern "C" {
            fn mi_option_disable(option: core::ffi::c_int);
        }
        mi_option_disable(MI_OPTION_ALLOW_THP);
        mi_option_disable(MI_OPTION_ALLOW_LARGE_OS_PAGES);
    }

    #[cfg(target_os = "linux")]
    // SAFETY: `prctl(PR_SET_THP_DISABLE, 1, 0, 0, 0)` disables transparent huge pages for the
    // calling process (and inherited child threads/arenas such as glibc, SQLite, and Mesa).
    unsafe {
        let _ = libc::prctl(libc::PR_SET_THP_DISABLE, 1, 0, 0, 0);
    }
}

/// Constrain glibc arenas for C libraries (libsqlite3, Mesa, Vulkan) that bypass the Rust
/// global allocator. Must run single-threaded at process startup before spawning worker threads.
pub fn constrain_glibc_arenas() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: `mallopt` is invoked at process startup before spawning threads with valid
    // glibc constants (`M_ARENA_MAX = -8`, `M_MMAP_THRESHOLD = -3`).
    unsafe {
        const M_ARENA_MAX: libc::c_int = -8;
        const M_MMAP_THRESHOLD: libc::c_int = -3;
        let _ = libc::mallopt(M_ARENA_MAX, 2);
        let _ = libc::mallopt(M_MMAP_THRESHOLD, 131_072);
    }
}

/// Stateless [`MemoryTrimPort`] adapter delegating to [`purge_allocator_memory`].
#[derive(Clone, Copy, Debug, Default)]
pub struct PlatformMemoryTrim;

impl MemoryTrimPort for PlatformMemoryTrim {
    fn purge_allocator_memory(&self) {
        purge_allocator_memory();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_trim_port_runs_without_error() {
        let port = PlatformMemoryTrim;
        port.purge_allocator_memory();
        trim_c_heap_throttled(0);
    }

    #[test]
    fn disable_thp_and_tune_allocator_disables_mimalloc_thp_options() {
        disable_thp_and_tune_allocator();
        // SAFETY: `mi_option_is_enabled` is exported by `libmimalloc-sys` and is read-only for
        // valid option IDs (`6` and `43`).
        unsafe {
            unsafe extern "C" {
                fn mi_option_is_enabled(option: core::ffi::c_int) -> bool;
            }
            assert!(!mi_option_is_enabled(43));
            assert!(!mi_option_is_enabled(6));
        }
    }
}
