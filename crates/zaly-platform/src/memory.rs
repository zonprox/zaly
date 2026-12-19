//! Allocator memory compaction and glibc arena tuning (`mimalloc` + `malloc_trim` / `mallopt`).

#![allow(unsafe_code)]

use std::sync::atomic::{AtomicI64, Ordering};

// Ensure `libmimalloc-sys` is linked so `mi_collect` resolves in standalone `zaly-platform` tests.
use mimalloc as _;
use zalo_domain::ports::platform::MemoryTrimPort;

static LAST_MALLOC_TRIM_SECS: AtomicI64 = AtomicI64::new(0);

/// Instruct `mimalloc` (Rust) and `glibc` (SQLite/Mesa/Vulkan) allocators to immediately
/// return free RAM pages back to the OS.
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
}

/// Return freed C-heap pages (libsqlite3/Mesa/Vulkan) back to the OS, at most once per
/// `min_interval_secs`.
pub fn trim_c_heap_throttled(min_interval_secs: u64) {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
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
            // SAFETY: `malloc_trim(0)` is a thread-safe glibc heap-trim call.
            unsafe {
                let _ = libc::malloc_trim(0);
            }
        }
    }
    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    {
        let _ = min_interval_secs;
        let _ = LAST_MALLOC_TRIM_SECS.load(Ordering::Relaxed);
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
}
