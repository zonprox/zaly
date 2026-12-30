//! Windows CredUI + `LogonUserW` + current-user SID verification adapter.
//!
//! Prompts only for the current Windows user (`CREDUIWIN_ENUMERATE_CURRENT_USER`, never
//! `CREDUIWIN_GENERIC`), unpacks the credential buffer, validates it via `LogonUserW`, and
//! verifies via `OpenProcessToken` + `GetTokenInformation(TokenUser)` + `EqualSid` that the
//! authenticated token matches the active process user.

#![allow(unsafe_code)]

use std::ptr;

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_CANCELLED, ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, GetLastError, HANDLE,
};
use windows_sys::Win32::Security::Credentials::{
    CREDUI_INFOW, CREDUIWIN_ENUMERATE_CURRENT_USER, CredUIPromptForWindowsCredentialsW,
    CredUnPackAuthenticationBufferW,
};
use windows_sys::Win32::Security::{
    EqualSid, GetTokenInformation, LOGON32_LOGON_INTERACTIVE, LOGON32_PROVIDER_DEFAULT, LogonUserW,
    TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::core::BOOL;

const MAX_CRED_CHARS: u32 = 4096;
const ERROR_LOGON_FAILURE: u32 = 1326;
const ERROR_ACCOUNT_RESTRICTION: u32 = 1327;
const ERROR_INVALID_LOGON_HOURS: u32 = 1328;
const ERROR_PASSWORD_EXPIRED: u32 = 1330;
const ERROR_ACCOUNT_DISABLED: u32 = 1331;

fn wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn zero_volatile_bytes(ptr: *mut u8, len: usize) {
    if ptr.is_null() {
        return;
    }
    for i in 0..len {
        // SAFETY: Caller guarantees `[ptr, ptr + len)` is valid writable memory.
        unsafe { ptr::write_volatile(ptr.add(i), 0) };
    }
}

struct CoTaskAuthBuf {
    ptr: *mut core::ffi::c_void,
    size: u32,
}

impl Drop for CoTaskAuthBuf {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            zero_volatile_bytes(self.ptr as *mut u8, self.size as usize);
            // SAFETY: `self.ptr` was allocated by `CredUIPromptForWindowsCredentialsW` via
            // COM task allocator and must be freed once with `CoTaskMemFree`.
            unsafe { CoTaskMemFree(self.ptr) };
            self.ptr = ptr::null_mut();
        }
    }
}

struct ZeroizingUtf16(Vec<u16>);

impl ZeroizingUtf16 {
    fn with_len(len: usize) -> Self {
        Self(vec![0u16; len])
    }

    fn as_slice(&self) -> &[u16] {
        &self.0
    }

    fn as_mut_ptr(&mut self) -> *mut u16 {
        self.0.as_mut_ptr()
    }
}

impl Drop for ZeroizingUtf16 {
    fn drop(&mut self) {
        let len_bytes = self.0.len().saturating_mul(core::mem::size_of::<u16>());
        zero_volatile_bytes(self.0.as_mut_ptr() as *mut u8, len_bytes);
    }
}

struct HandleGuard(HANDLE);

impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` is an owned Win32 token handle opened by `OpenProcessToken` or `LogonUserW`.
            unsafe { CloseHandle(self.0) };
            self.0 = ptr::null_mut();
        }
    }
}

fn should_omit_logon_domain(user_nul: &[u16], domain_nul: &[u16]) -> bool {
    let has_domain = domain_nul.first().copied().unwrap_or(0) != 0;
    if !has_domain {
        return true;
    }
    // Down-level `DOMAIN\user` or UPN `user@domain` usernames require `lpszDomain = NULL`.
    user_nul
        .iter()
        .take_while(|&&ch| ch != 0)
        .any(|&ch| ch == b'\\' as u16 || ch == b'@' as u16)
}

fn read_token_user_buf(token: HANDLE) -> Result<Vec<u8>, String> {
    let mut needed: u32 = 0;
    // SAFETY: Querying required `TOKEN_USER` buffer size with `tokeninformation = NULL`.
    let first_ok =
        unsafe { GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut needed) };
    if first_ok != 0 || needed == 0 {
        return Err("failed to query Windows token user size".into());
    }
    // SAFETY: `GetLastError` is thread-local and reads the result of `GetTokenInformation`.
    let first_err = unsafe { GetLastError() };
    if first_err != ERROR_INSUFFICIENT_BUFFER {
        return Err(format!(
            "GetTokenInformation size failed (code {first_err})"
        ));
    }
    let mut buf = vec![0u8; (needed as usize).max(core::mem::size_of::<TOKEN_USER>())];
    // SAFETY: `buf` has length `needed` bytes and `TOKEN_USER` alignment is <= pointer size,
    // which is checked via `align_to` / `read_unaligned` by callers.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr() as *mut core::ffi::c_void,
            buf.len() as u32,
            &mut needed,
        )
    };
    if ok == 0 {
        // SAFETY: Thread-local Win32 error lookup.
        let err = unsafe { GetLastError() };
        return Err(format!("GetTokenInformation failed (code {err})"));
    }
    Ok(buf)
}

fn verify_same_windows_user(logon_token: HANDLE) -> Result<bool, String> {
    let mut proc_token_raw: HANDLE = ptr::null_mut();
    // SAFETY: `GetCurrentProcess` returns a pseudo-handle; `proc_token_raw` receives an owned
    // handle closed via `HandleGuard`.
    let open_ok =
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut proc_token_raw) };
    if open_ok == 0 || proc_token_raw.is_null() {
        // SAFETY: Thread-local Win32 error lookup.
        let err = unsafe { GetLastError() };
        return Err(format!("OpenProcessToken failed (code {err})"));
    }
    let proc_token = HandleGuard(proc_token_raw);

    let proc_buf = read_token_user_buf(proc_token.0)?;
    let logon_buf = read_token_user_buf(logon_token)?;

    // SAFETY: Both `proc_buf` and `logon_buf` were populated by `GetTokenInformation(TokenUser)`
    // with `len >= size_of::<TOKEN_USER>()`; reading unaligned extracts `SID_AND_ATTRIBUTES.Sid`
    // pointing inside each respective owned `Vec<u8>`.
    let (proc_sid, logon_sid) = unsafe {
        let pu = ptr::read_unaligned(proc_buf.as_ptr() as *const TOKEN_USER);
        let lu = ptr::read_unaligned(logon_buf.as_ptr() as *const TOKEN_USER);
        (pu.User.Sid, lu.User.Sid)
    };
    if proc_sid.is_null() || logon_sid.is_null() {
        return Ok(false);
    }
    // SAFETY: Both SID pointers point into live `TOKEN_USER` buffers `proc_buf` and `logon_buf`.
    let same = unsafe { EqualSid(proc_sid, logon_sid) };
    Ok(same != 0)
}

pub fn is_supported() -> bool {
    true
}

pub async fn authenticate(prompt: &str) -> Result<bool, String> {
    let msg = prompt.to_string();
    tokio::task::spawn_blocking(move || authenticate_blocking(&msg))
        .await
        .map_err(|e| format!("Windows auth worker failed: {e}"))?
}

fn authenticate_blocking(prompt: &str) -> Result<bool, String> {
    let caption = wide_nul("Zaly");
    let message = wide_nul(prompt);
    let ui_info = CREDUI_INFOW {
        cbSize: core::mem::size_of::<CREDUI_INFOW>() as u32,
        hwndParent: ptr::null_mut(),
        pszMessageText: message.as_ptr(),
        pszCaptionText: caption.as_ptr(),
        hbmBanner: ptr::null_mut(),
    };
    let mut auth_package: u32 = 0;
    let mut out_buf_raw: *mut core::ffi::c_void = ptr::null_mut();
    let mut out_size: u32 = 0;
    let mut save: BOOL = 0;

    // SAFETY: `caption` and `message` stay alive and NUL-terminated for the duration of
    // `CredUIPromptForWindowsCredentialsW`; `ui_info.cbSize` matches the struct size.
    // `CREDUIWIN_ENUMERATE_CURRENT_USER` restricts prompt enumeration to the active user.
    let status = unsafe {
        CredUIPromptForWindowsCredentialsW(
            &ui_info,
            0,
            &mut auth_package,
            ptr::null(),
            0,
            &mut out_buf_raw,
            &mut out_size,
            &mut save,
            CREDUIWIN_ENUMERATE_CURRENT_USER,
        )
    };
    let _auth_buf_guard = CoTaskAuthBuf {
        ptr: out_buf_raw,
        size: out_size,
    };

    if status == ERROR_CANCELLED {
        return Ok(false);
    }
    if status != ERROR_SUCCESS {
        return Err(format!(
            "Windows credential prompt failed (error code {status})"
        ));
    }
    if out_buf_raw.is_null() || out_size == 0 {
        return Ok(false);
    }

    let mut user_len: u32 = 0;
    let mut domain_len: u32 = 0;
    let mut pass_len: u32 = 0;
    // SAFETY: First pass with NULL output pointers queries required buffer lengths.
    let probe_ok = unsafe {
        CredUnPackAuthenticationBufferW(
            0,
            out_buf_raw,
            out_size,
            ptr::null_mut(),
            &mut user_len,
            ptr::null_mut(),
            &mut domain_len,
            ptr::null_mut(),
            &mut pass_len,
        )
    };
    if probe_ok == 0 {
        // SAFETY: Thread-local Win32 error lookup.
        let err = unsafe { GetLastError() };
        if err != ERROR_INSUFFICIENT_BUFFER {
            return Err(format!(
                "CredUnPackAuthenticationBufferW probe failed (error code {err})"
            ));
        }
    }
    if user_len == 0
        || user_len > MAX_CRED_CHARS
        || domain_len > MAX_CRED_CHARS
        || pass_len > MAX_CRED_CHARS
    {
        return Err("Windows credential buffer exceeded bounds".into());
    }

    let mut user_buf = ZeroizingUtf16::with_len(user_len as usize);
    let mut domain_buf = ZeroizingUtf16::with_len((domain_len as usize).max(1));
    let mut pass_buf = ZeroizingUtf16::with_len((pass_len as usize).max(1));
    let mut u_cap = user_len;
    let mut d_cap = domain_buf.as_slice().len() as u32;
    let mut p_cap = pass_buf.as_slice().len() as u32;

    // SAFETY: `user_buf`, `domain_buf`, and `pass_buf` have capacities matching the queried lengths
    // and are zeroed on drop via `ZeroizingUtf16`.
    let unpack_ok = unsafe {
        CredUnPackAuthenticationBufferW(
            0,
            out_buf_raw,
            out_size,
            user_buf.as_mut_ptr(),
            &mut u_cap,
            domain_buf.as_mut_ptr(),
            &mut d_cap,
            pass_buf.as_mut_ptr(),
            &mut p_cap,
        )
    };
    if unpack_ok == 0 {
        // SAFETY: Thread-local Win32 error lookup.
        let err = unsafe { GetLastError() };
        return Err(format!(
            "CredUnPackAuthenticationBufferW failed (error code {err})"
        ));
    }

    let omit_domain = should_omit_logon_domain(user_buf.as_slice(), domain_buf.as_slice());
    let domain_ptr = if omit_domain {
        ptr::null()
    } else {
        domain_buf.as_slice().as_ptr()
    };

    let mut logon_token_raw: HANDLE = ptr::null_mut();
    // SAFETY: All three string pointers are NUL-terminated UTF-16 buffers owned by stack guards.
    let logon_ok = unsafe {
        LogonUserW(
            user_buf.as_slice().as_ptr(),
            domain_ptr,
            pass_buf.as_slice().as_ptr(),
            LOGON32_LOGON_INTERACTIVE,
            LOGON32_PROVIDER_DEFAULT,
            &mut logon_token_raw,
        )
    };
    drop(pass_buf);
    drop(domain_buf);
    drop(user_buf);

    if logon_ok == 0 || logon_token_raw.is_null() {
        // SAFETY: Thread-local Win32 error lookup.
        let err = unsafe { GetLastError() };
        if matches!(
            err,
            ERROR_LOGON_FAILURE
                | ERROR_ACCOUNT_RESTRICTION
                | ERROR_INVALID_LOGON_HOURS
                | ERROR_PASSWORD_EXPIRED
                | ERROR_ACCOUNT_DISABLED
        ) {
            return Ok(false);
        }
        return Err(format!(
            "Windows logon verification failed (error code {err})"
        ));
    }

    let logon_token = HandleGuard(logon_token_raw);
    verify_same_windows_user(logon_token.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zeroizing_utf16_clears_buffer_and_domain_rules_match_logon_user() {
        let u_plain = wide_nul("alice");
        let u_downlevel = wide_nul("WORKGROUP\\alice");
        let u_upn = wide_nul("alice@example.com");
        let d_empty = wide_nul("");
        let d_set = wide_nul("WORKGROUP");

        assert!(should_omit_logon_domain(&u_plain, &d_empty));
        assert!(!should_omit_logon_domain(&u_plain, &d_set));
        assert!(should_omit_logon_domain(&u_downlevel, &d_set));
        assert!(should_omit_logon_domain(&u_upn, &d_set));

        let mut buf = [0x1234u16; 8];
        zero_volatile_bytes(
            buf.as_mut_ptr() as *mut u8,
            buf.len() * core::mem::size_of::<u16>(),
        );
        assert!(buf.iter().all(|&c| c == 0));
    }
}
