//! macOS one-shot hotkey availability probe via Carbon `RegisterEventHotKey` + immediate unregister.

#![allow(unsafe_code)]

use std::ffi::c_void;

use zalo_domain::model::HotkeyAvailability;

use super::ParsedHotkey;

#[repr(C)]
#[derive(Clone, Copy)]
struct EventHotKeyID {
    signature: u32,
    id: u32,
}

const CMD_KEY: u32 = 1 << 8;
const SHIFT_KEY: u32 = 1 << 9;
const OPTION_KEY: u32 = 1 << 11;
const CONTROL_KEY: u32 = 1 << 12;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn GetApplicationEventTarget() -> *mut c_void;
    fn RegisterEventHotKey(
        hot_key_code: u32,
        hot_key_modifiers: u32,
        hot_key_id: EventHotKeyID,
        target: *mut c_void,
        options: u32,
        out_ref: *mut *mut c_void,
    ) -> i32;
    fn UnregisterEventHotKey(hot_key: *mut c_void) -> i32;
}

fn mac_keycode(key: &str) -> Option<u32> {
    match key {
        "a" => Some(0x00),
        "s" => Some(0x01),
        "d" => Some(0x02),
        "f" => Some(0x03),
        "h" => Some(0x04),
        "g" => Some(0x05),
        "z" => Some(0x06),
        "x" => Some(0x07),
        "c" => Some(0x08),
        "v" => Some(0x09),
        "b" => Some(0x0B),
        "q" => Some(0x0C),
        "w" => Some(0x0D),
        "e" => Some(0x0E),
        "r" => Some(0x0F),
        "y" => Some(0x10),
        "t" => Some(0x11),
        "1" => Some(0x12),
        "2" => Some(0x13),
        "3" => Some(0x14),
        "4" => Some(0x15),
        "6" => Some(0x16),
        "5" => Some(0x17),
        "9" => Some(0x19),
        "7" => Some(0x1A),
        "8" => Some(0x1C),
        "0" => Some(0x1D),
        "o" => Some(0x1F),
        "u" => Some(0x20),
        "i" => Some(0x22),
        "p" => Some(0x23),
        "l" => Some(0x25),
        "j" => Some(0x26),
        "k" => Some(0x28),
        "n" => Some(0x2D),
        "m" => Some(0x2E),
        "space" => Some(0x31),
        "," => Some(0x2B),
        _ => None,
    }
}

pub(super) fn probe(parsed: &ParsedHotkey) -> HotkeyAvailability {
    let Some(kc) = mac_keycode(&parsed.key) else {
        return HotkeyAvailability::Unknown;
    };
    let mut mods: u32 = 0;
    if parsed.meta {
        mods |= CMD_KEY;
    }
    if parsed.shift {
        mods |= SHIFT_KEY;
    }
    if parsed.alt {
        mods |= OPTION_KEY;
    }
    if parsed.ctrl {
        mods |= CONTROL_KEY;
    }
    let hk_id = EventHotKeyID {
        signature: u32::from_be_bytes(*b"ZALY"),
        id: 1,
    };
    let mut hk_ref: *mut c_void = std::ptr::null_mut();
    // SAFETY: Registers and immediately unregisters a transient Carbon event hotkey on the app target.
    unsafe {
        let target = GetApplicationEventTarget();
        if target.is_null() {
            return HotkeyAvailability::Unknown;
        }
        let status = RegisterEventHotKey(kc, mods, hk_id, target, 0, &mut hk_ref);
        if status == 0 && !hk_ref.is_null() {
            let _ = UnregisterEventHotKey(hk_ref);
            HotkeyAvailability::Available
        } else if status == -9878 {
            // eventHotKeyExistsErr
            HotkeyAvailability::Conflict
        } else {
            HotkeyAvailability::Unknown
        }
    }
}
