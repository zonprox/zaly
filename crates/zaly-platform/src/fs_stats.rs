//! OS filesystem disk capacity statistics (`statvfs` on Unix, `GetDiskFreeSpaceExW` on Windows).

#![allow(unsafe_code)]

use std::path::Path;

use zalo_domain::ports::platform::{DiskSpacePort, DiskSpaceStats};

/// Query total and caller-available disk bytes for the filesystem containing `path`.
#[cfg(unix)]
pub fn disk_space_of(path: &Path) -> DiskSpaceStats {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let mut probe = path;
    while !probe.exists() {
        match probe.parent() {
            Some(p) => probe = p,
            None => return DiskSpaceStats::default(),
        }
    }
    let Ok(cpath) = CString::new(probe.as_os_str().as_bytes()) else {
        return DiskSpaceStats::default();
    };
    // SAFETY: `cpath` is a valid NUL-terminated path and `st` is zero-initialized before
    // `libc::statvfs` populates it.
    unsafe {
        let mut st: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(cpath.as_ptr(), &mut st) == 0 {
            let frsize = if st.f_frsize > 0 {
                st.f_frsize as u64
            } else {
                st.f_bsize as u64
            };
            let total_bytes = (st.f_blocks as u64).saturating_mul(frsize);
            let free_bytes = (st.f_bavail as u64).saturating_mul(frsize);
            return DiskSpaceStats {
                total_bytes,
                free_bytes,
            };
        }
    }
    DiskSpaceStats::default()
}

/// Query total and caller-available disk bytes for the filesystem containing `path`.
#[cfg(target_os = "windows")]
pub fn disk_space_of(path: &Path) -> DiskSpaceStats {
    use std::os::windows::ffi::OsStrExt as _;

    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let mut probe = path;
    while !probe.exists() {
        match probe.parent() {
            Some(p) => probe = p,
            None => return DiskSpaceStats::default(),
        }
    }
    let wide: Vec<u16> = probe
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut avail: u64 = 0;
    let mut total: u64 = 0;
    let mut free: u64 = 0;
    // SAFETY: `wide` is a valid NUL-terminated UTF-16 path and output pointers reference
    // stack-allocated `u64` variables for the duration of the Win32 call.
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, &mut total, &mut free) };
    if ok != 0 {
        DiskSpaceStats {
            total_bytes: total,
            free_bytes: avail,
        }
    } else {
        DiskSpaceStats::default()
    }
}

/// Query total and caller-available disk bytes for the filesystem containing `path`.
#[cfg(not(any(unix, target_os = "windows")))]
pub fn disk_space_of(_path: &Path) -> DiskSpaceStats {
    DiskSpaceStats::default()
}

/// Stateless [`DiskSpacePort`] adapter delegating to [`disk_space_of`].
#[derive(Clone, Copy, Debug, Default)]
pub struct PlatformDiskSpace;

impl DiskSpacePort for PlatformDiskSpace {
    fn disk_space_of(&self, path: &Path) -> DiskSpaceStats {
        disk_space_of(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_space_of_temp_dir_reports_capacity() {
        let stats = PlatformDiskSpace.disk_space_of(&std::env::temp_dir());
        assert!(stats.total_bytes > 0);
        assert!(stats.free_bytes <= stats.total_bytes);
    }
}
