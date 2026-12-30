//! Windows one-shot hotkey availability probe (`RegisterHotKey` + immediate `UnregisterHotKey`).

#![allow(unsafe_code)]

use std::ptr;

use windows_sys::Win32::Foundation::{ERROR_HOTKEY_ALREADY_REGISTERED, GetLastError};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey, UnregisterHotKey,
};
use zalo_domain::model::HotkeyAvailability;

use super::ParsedHotkey;

fn virtual_key(key: &str) -> Option<u32> {
    if key.len() == 1 {
        let b = key.as_bytes()[0].to_ascii_uppercase();
        if b.is_ascii_alphanumeric() {
            return Some(b as u32);
        }
    }
    match key {
        "f1" => Some(0x70),
        "f2" => Some(0x71),
        "f3" => Some(0x72),
        "f4" => Some(0x73),
        "f5" => Some(0x74),
        "f6" => Some(0x75),
        "f7" => Some(0x76),
        "f8" => Some(0x77),
        "f9" => Some(0x78),
        "f10" => Some(0x79),
        "f11" => Some(0x7A),
        "f12" => Some(0x7B),
        "print" | "printscreen" => Some(0x2C),
        "space" => Some(0x20),
        "," => Some(0xBC),
        _ => None,
    }
}

pub(super) fn probe(parsed: &ParsedHotkey) -> HotkeyAvailability {
    let Some(vk) = virtual_key(&parsed.key) else {
        return HotkeyAvailability::Unknown;
    };
    let mut mods: u32 = MOD_NOREPEAT;
    if parsed.ctrl {
        mods |= MOD_CONTROL;
    }
    if parsed.alt {
        mods |= MOD_ALT;
    }
    if parsed.shift {
        mods |= MOD_SHIFT;
    }
    if parsed.meta {
        mods |= MOD_WIN;
    }

    const PROBE_ID: i32 = 0x5A4C;
    // SAFETY: One-shot thread-scoped `RegisterHotKey` immediately followed by `UnregisterHotKey`.
    unsafe {
        if RegisterHotKey(ptr::null_mut(), PROBE_ID, mods, vk) != 0 {
            let _ = UnregisterHotKey(ptr::null_mut(), PROBE_ID);
            HotkeyAvailability::Available
        } else if GetLastError() == ERROR_HOTKEY_ALREADY_REGISTERED {
            HotkeyAvailability::Conflict
        } else {
            HotkeyAvailability::Unknown
        }
    }
}
