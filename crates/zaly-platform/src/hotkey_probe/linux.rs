//! Linux one-shot hotkey probe: pure-Rust X11 `GrabKey` + `UngrabKey` on X11,
//! `HotkeyAvailability::Unknown` on Wayland (where compositors do not expose global grab probing).

use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{ConnectionExt as _, GrabMode, ModMask};
use zalo_domain::model::HotkeyAvailability;

use super::ParsedHotkey;

fn keysym_for_key(key: &str) -> Option<u32> {
    if key.len() == 1 {
        let ch = key.chars().next()?;
        if ch.is_ascii_alphanumeric() {
            return Some(ch.to_ascii_lowercase() as u32);
        }
    }
    match key {
        "f1" => Some(0xffbe),
        "f2" => Some(0xffbf),
        "f3" => Some(0xffc0),
        "f4" => Some(0xffc1),
        "f5" => Some(0xffc2),
        "f6" => Some(0xffc3),
        "f7" => Some(0xffc4),
        "f8" => Some(0xffc5),
        "f9" => Some(0xffc6),
        "f10" => Some(0xffc7),
        "f11" => Some(0xffc8),
        "f12" => Some(0xffc9),
        "print" | "printscreen" => Some(0xff61),
        "space" => Some(0x0020),
        _ => None,
    }
}

pub(super) fn probe(parsed: &ParsedHotkey) -> HotkeyAvailability {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        return HotkeyAvailability::Unknown;
    }
    let Some(target_sym) = keysym_for_key(&parsed.key) else {
        return HotkeyAvailability::Unknown;
    };
    let Ok((conn, screen_num)) = x11rb::connect(None) else {
        return HotkeyAvailability::Unknown;
    };
    let setup = conn.setup();
    let min_kc = setup.min_keycode;
    let max_kc = setup.max_keycode;
    let count = max_kc.saturating_sub(min_kc).saturating_add(1);
    let Ok(mapping_cookie) = conn.get_keyboard_mapping(min_kc, count) else {
        return HotkeyAvailability::Unknown;
    };
    let Ok(mapping) = mapping_cookie.reply() else {
        return HotkeyAvailability::Unknown;
    };
    let per = mapping.keysyms_per_keycode as usize;
    if per == 0 {
        return HotkeyAvailability::Unknown;
    }

    let mut found_keycode: Option<u8> = None;
    for (idx, chunk) in mapping.keysyms.chunks_exact(per).enumerate() {
        if chunk.contains(&target_sym) {
            found_keycode = Some(min_kc.saturating_add(idx as u8));
            break;
        }
    }
    let Some(keycode) = found_keycode else {
        return HotkeyAvailability::Unknown;
    };

    let mut mask = ModMask::from(0u16);
    if parsed.ctrl {
        mask |= ModMask::CONTROL;
    }
    if parsed.alt {
        mask |= ModMask::M1;
    }
    if parsed.shift {
        mask |= ModMask::SHIFT;
    }
    if parsed.meta {
        mask |= ModMask::M4;
    }

    let root = setup.roots[screen_num].root;
    let grab = conn.grab_key(false, root, mask, keycode, GrabMode::ASYNC, GrabMode::ASYNC);
    let Ok(cookie) = grab else {
        return HotkeyAvailability::Unknown;
    };
    match cookie.check() {
        Ok(()) => {
            let _ = conn.ungrab_key(keycode, root, mask);
            let _ = conn.flush();
            HotkeyAvailability::Available
        }
        Err(_) => HotkeyAvailability::Conflict,
    }
}
