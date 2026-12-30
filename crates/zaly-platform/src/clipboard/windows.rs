//! Windows Win32 `CF_DIBV5` / `CF_DIB` clipboard reader backed by [`super::dib`].

#![allow(unsafe_code)]

use std::ptr;

use windows_sys::Win32::Foundation::HGLOBAL;
use windows_sys::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows_sys::Win32::System::Ole::{CF_DIB, CF_DIBV5};

struct ClipboardGuard;

impl ClipboardGuard {
    fn open() -> Option<Self> {
        // SAFETY: `OpenClipboard(null)` opens the clipboard for the current task; paired with
        // `CloseClipboard` in `Drop`.
        let ok = unsafe { OpenClipboard(ptr::null_mut()) };
        if ok != 0 { Some(Self) } else { None }
    }
}

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        // SAFETY: Only constructed after `OpenClipboard` returned non-zero on this thread.
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

struct GlobalLockGuard {
    handle: HGLOBAL,
}

impl Drop for GlobalLockGuard {
    fn drop(&mut self) {
        // SAFETY: `self.handle` was successfully locked with `GlobalLock` and remains valid
        // while the clipboard is held open by `ClipboardGuard`.
        unsafe {
            let _ = GlobalUnlock(self.handle);
        }
    }
}

/// Read an image from the Windows clipboard using `CF_DIBV5` first, falling back to `CF_DIB`.
pub fn read_clipboard_image_rgba() -> Option<(u32, u32, Vec<u8>)> {
    let _clip = ClipboardGuard::open()?;

    for format in [CF_DIBV5 as u32, CF_DIB as u32] {
        // SAFETY: Clipboard is open via `_clip`. `GetClipboardData` returns a clipboard-owned
        // `HANDLE` (`HGLOBAL` for `CF_DIB`/`CF_DIBV5`) valid until `CloseClipboard`.
        let handle = unsafe { GetClipboardData(format) as HGLOBAL };
        if handle.is_null() {
            continue;
        }
        // SAFETY: `handle` is a non-null global memory handle returned by `GetClipboardData`.
        let size = unsafe { GlobalSize(handle) };
        if size == 0 || size > super::dib::MAX_DIB_RAW_BYTES {
            continue;
        }
        // SAFETY: `GlobalLock` pins `handle` for the lifetime of `_lock` before `CloseClipboard`.
        let ptr = unsafe { GlobalLock(handle) as *const u8 };
        if ptr.is_null() {
            continue;
        }
        let _lock = GlobalLockGuard { handle };
        // SAFETY: `ptr` is non-null, locked by `GlobalLock`, and `size` was obtained from
        // `GlobalSize(handle)` while the clipboard remains open.
        let bytes = unsafe { std::slice::from_raw_parts(ptr, size) };
        if let Some(decoded) = super::dib::decode_dib_to_rgba(bytes) {
            return Some(decoded);
        }
    }

    None
}
