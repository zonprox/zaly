//! Linux active-monitor screenshot capture (100% safe Rust):
//! - X11: pure-Rust `x11rb` (`QueryPointer` + RandR CRTC bounds + `GetImage`, zero subprocesses).
//! - Wayland: compositor-native single-output `grim` -> `xdg-desktop-portal` Screenshot over `zbus`
//!   with automatic active-monitor sub-rectangle cropping when a virtual desktop composite is returned.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use x11rb::connection::Connection as _;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xproto::{ConnectionExt as _, ImageFormat};
use zalo_domain::model::CapturedMonitor;
use zbus::{Connection, Proxy, Variant};

use super::{MonitorHint, crop_rgba};

pub(super) fn capture_active_monitor(hint: Option<MonitorHint>) -> Result<CapturedMonitor, String> {
    let on_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
    if on_wayland {
        if let Ok(cap) = capture_wayland_grim(hint) {
            return Ok(cap);
        }
        if let Ok(cap) = capture_wayland_portal(hint) {
            return Ok(cap);
        }
        // XWayland fallback if compositor exposes X11 display
        if let Ok(cap) = capture_x11_active_monitor(hint) {
            return Ok(cap);
        }
        return Err(
            "Unable to capture Wayland screen (install grim or enable xdg-desktop-portal Screenshot)"
                .to_string(),
        );
    }

    capture_x11_active_monitor(hint).or_else(|e| {
        capture_wayland_portal(hint)
            .map_err(|e2| format!("X11 capture failed ({e}); portal failed ({e2})"))
    })
}

/// Detect the Wayland output name under the cursor (Hyprland / Sway) and capture ONLY that output via `grim`.
fn capture_wayland_grim(hint: Option<MonitorHint>) -> Result<CapturedMonitor, String> {
    let active_output = detect_wayland_active_output();
    let mut cmd = Command::new("grim");
    if let Some((ref name, _, _, _, _, _)) = active_output {
        cmd.arg("-o").arg(name);
    }
    cmd.arg("-t").arg("png").arg("-");
    let output = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| format!("grim launch failed: {e}"))?;
    if !output.status.success() || output.stdout.is_empty() {
        return Err("grim returned empty output".to_string());
    }
    let dyn_img =
        image::load_from_memory(&output.stdout).map_err(|e| format!("decode grim png: {e}"))?;
    let rgba_img = dyn_img.to_rgba8();
    let (w, h) = rgba_img.dimensions();
    if w == 0 || h == 0 {
        return Err("grim captured empty image".to_string());
    }

    if let Some((_, ox, oy, _lw, _lh, scale)) = active_output {
        return Ok(CapturedMonitor {
            display_index: hint.map(|x| x.display_index).unwrap_or(0),
            origin_x: ox,
            origin_y: oy,
            width_px: w,
            height_px: h,
            scale_factor: scale.max(1.0),
            rgba: rgba_img.into_raw(),
        });
    }

    crop_composite_to_hint(rgba_img.into_raw(), w, h, hint)
}

/// Query Hyprland (`hyprctl`) or Sway (`swaymsg`) for the focused/cursor output `(name, x, y, w, h, scale)`.
fn detect_wayland_active_output() -> Option<(String, i32, i32, u32, u32, f32)> {
    // Hyprland: read `monitors -j` and `cursorpos -j`
    if let Ok(mon_out) = Command::new("hyprctl")
        .args(["monitors", "-j"])
        .stdin(Stdio::null())
        .output()
        && mon_out.status.success()
        && let Ok(monitors) = serde_json::from_slice::<Vec<serde_json::Value>>(&mon_out.stdout)
    {
        let cursor = Command::new("hyprctl")
            .args(["cursorpos", "-j"])
            .stdin(Stdio::null())
            .output()
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| serde_json::from_slice::<serde_json::Value>(&o.stdout).ok())
            .and_then(|v| Some((v.get("x")?.as_i64()? as i32, v.get("y")?.as_i64()? as i32)));
        let pick = |m: &serde_json::Value| -> Option<(String, i32, i32, u32, u32, f32)> {
            let name = m.get("name")?.as_str()?.to_string();
            let x = m.get("x")?.as_i64()? as i32;
            let y = m.get("y")?.as_i64()? as i32;
            let scale = m.get("scale").and_then(|v| v.as_f64()).unwrap_or(1.0) as f32;
            let w = m.get("width")?.as_u64()? as u32;
            let h = m.get("height")?.as_u64()? as u32;
            Some((name, x, y, w, h, scale))
        };
        if let Some((cx, cy)) = cursor {
            for m in &monitors {
                if let Some((name, x, y, w, h, scale)) = pick(m) {
                    let lw = (w as f32 / scale.max(1.0)).round() as i32;
                    let lh = (h as f32 / scale.max(1.0)).round() as i32;
                    if cx >= x && cx < x + lw && cy >= y && cy < y + lh {
                        return Some((name, x, y, w, h, scale));
                    }
                }
            }
        }
        if let Some(focused) = monitors
            .iter()
            .find(|m| m.get("focused").and_then(|v| v.as_bool()).unwrap_or(false))
            .and_then(pick)
        {
            return Some(focused);
        }
    }

    // Sway: read `swaymsg -t get_outputs`
    if let Ok(out) = Command::new("swaymsg")
        .args(["-t", "get_outputs"])
        .stdin(Stdio::null())
        .output()
        && out.status.success()
        && let Ok(outputs) = serde_json::from_slice::<Vec<serde_json::Value>>(&out.stdout)
        && let Some(focused) = outputs
            .iter()
            .find(|o| o.get("focused").and_then(|v| v.as_bool()).unwrap_or(false))
    {
        let name = focused.get("name")?.as_str()?.to_string();
        let rect = focused.get("rect")?;
        let x = rect.get("x")?.as_i64()? as i32;
        let y = rect.get("y")?.as_i64()? as i32;
        let w = rect.get("width")?.as_u64()? as u32;
        let h = rect.get("height")?.as_u64()? as u32;
        let scale = focused.get("scale").and_then(|v| v.as_f64()).unwrap_or(1.0) as f32;
        return Some((name, x, y, w, h, scale));
    }

    None
}

/// Capture screenshot via `org.freedesktop.portal.Screenshot` over `zbus` (GNOME/KDE Wayland).
fn capture_wayland_portal(hint: Option<MonitorHint>) -> Result<CapturedMonitor, String> {
    use futures_lite::stream::StreamExt as _;
    use zbus::match_rule::MatchRule;

    let uri: String = zbus::block_on(async {
        let conn = Connection::session()
            .await
            .map_err(|e| format!("session bus: {e}"))?;
        let proxy = Proxy::new(
            &conn,
            "org.freedesktop.portal.Desktop",
            "/org/freedesktop/portal/desktop",
            "org.freedesktop.portal.Screenshot",
        )
        .await
        .map_err(|e| format!("portal proxy: {e}"))?;

        let token = format!(
            "zaly_shot_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let sender_name = conn
            .unique_name()
            .map(|n| n.as_str().trim_start_matches(':').replace('.', "_"))
            .unwrap_or_else(|| "zaly".to_string());
        let expected_path =
            format!("/org/freedesktop/portal/desktop/request/{sender_name}/{token}");

        let rule = MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface("org.freedesktop.portal.Request")
            .member("Response")
            .path(expected_path.as_str())
            .build()
            .map_err(|e| format!("match rule: {e}"))?;
        let mut stream = zbus::MessageStream::for_match_rule(rule, &conn, None)
            .await
            .map_err(|e| format!("portal signal stream: {e}"))?;

        let mut opts: HashMap<&str, Variant<'_>> = HashMap::new();
        opts.insert("handle_token", Variant::from(token.as_str()));
        opts.insert("modal", Variant::from(false));
        opts.insert("interactive", Variant::from(false));

        let _handle: zbus::OwnedObjectPath = proxy
            .call("Screenshot", &("", opts))
            .await
            .map_err(|e| format!("portal Screenshot call: {e}"))?;

        while let Some(Ok(msg)) = stream.next().await {
            if let Ok((response_code, results)) = msg
                .body()
                .deserialize::<(u32, HashMap<String, zbus::OwnedVariant>)>()
            {
                if response_code != 0 {
                    return Err(format!(
                        "portal screenshot cancelled (code {response_code})"
                    ));
                }
                if let Some(val) = results.get("uri")
                    && let Ok(s) = <&str>::try_from(val)
                {
                    return Ok(s.to_string());
                }
                return Err("portal screenshot response missing uri".to_string());
            }
        }
        Err("portal screenshot signal closed without response".to_string())
    })?;

    let path = uri_to_local_path(&uri)?;
    let bytes = std::fs::read(&path).map_err(|e| format!("read portal screenshot: {e}"))?;
    let _ = std::fs::remove_file(&path);
    let dyn_img =
        image::load_from_memory(&bytes).map_err(|e| format!("decode portal screenshot: {e}"))?;
    let rgba = dyn_img.to_rgba8();
    let (w, h) = rgba.dimensions();
    crop_composite_to_hint(rgba.into_raw(), w, h, hint)
}

fn uri_to_local_path(uri: &str) -> Result<PathBuf, String> {
    let raw = uri
        .trim()
        .strip_prefix("file://")
        .ok_or_else(|| format!("unsupported screenshot uri: {uri}"))?;
    let mut out = Vec::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(v) = u8::from_str_radix(hex_str, 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    let decoded = String::from_utf8(out).map_err(|e| format!("invalid utf-8 uri: {e}"))?;
    Ok(PathBuf::from(decoded))
}

/// If a Wayland portal returned a multi-monitor desktop composite larger than `hint`, crop cleanly
/// to the active display rectangle so the annotation editor always opens 1:1 on that monitor.
fn crop_composite_to_hint(
    rgba: Vec<u8>,
    w: u32,
    h: u32,
    hint: Option<MonitorHint>,
) -> Result<CapturedMonitor, String> {
    let Some(hinfo) = hint else {
        return Ok(CapturedMonitor {
            display_index: 0,
            origin_x: 0,
            origin_y: 0,
            width_px: w,
            height_px: h,
            scale_factor: 1.0,
            rgba,
        });
    };
    let scale = if hinfo.scale_factor.is_finite() && hinfo.scale_factor > 0.25 {
        hinfo.scale_factor
    } else {
        1.0
    };
    let expected_w = (hinfo.width_logical as f32 * scale).round().max(1.0) as u32;
    let expected_h = (hinfo.height_logical as f32 * scale).round().max(1.0) as u32;
    let is_composite = w > expected_w.saturating_add(4) || h > expected_h.saturating_add(4);
    if is_composite {
        let cx = ((hinfo.origin_x.max(0) as f32) * scale).round() as u32;
        let cy = ((hinfo.origin_y.max(0) as f32) * scale).round() as u32;
        if cx < w
            && cy < h
            && let Some(cropped) = crop_rgba(&rgba, w, h, cx, cy, expected_w, expected_h)
        {
            let cw = expected_w.min(w - cx);
            let ch = expected_h.min(h - cy);
            return Ok(CapturedMonitor {
                display_index: hinfo.display_index,
                origin_x: hinfo.origin_x,
                origin_y: hinfo.origin_y,
                width_px: cw,
                height_px: ch,
                scale_factor: scale,
                rgba: cropped,
            });
        }
    }
    Ok(CapturedMonitor {
        display_index: hinfo.display_index,
        origin_x: hinfo.origin_x,
        origin_y: hinfo.origin_y,
        width_px: w,
        height_px: h,
        scale_factor: scale,
        rgba,
    })
}

/// Pure-Rust X11 active-monitor capture via `x11rb` + RandR (zero `unsafe`, zero subprocesses).
fn capture_x11_active_monitor(hint: Option<MonitorHint>) -> Result<CapturedMonitor, String> {
    let (conn, screen_num) =
        x11rb::connect(None).map_err(|e| format!("X11 connect failed: {e}"))?;
    let screen = &conn.setup().roots[screen_num];
    let root = screen.root;
    let root_w = screen.width_in_pixels;
    let root_h = screen.height_in_pixels;

    let pointer = conn
        .query_pointer(root)
        .map_err(|e| format!("X11 query_pointer: {e}"))?
        .reply()
        .map_err(|e| format!("X11 query_pointer reply: {e}"))?;
    let px = pointer.root_x as i32;
    let py = pointer.root_y as i32;

    // Resolve active RandR monitor rectangle containing the mouse cursor.
    let mut target_rect: Option<(usize, i32, i32, u16, u16)> = None;
    if let Ok(cookie) = conn.randr_get_screen_resources_current(root)
        && let Ok(res) = cookie.reply()
    {
        let mut idx = 0usize;
        for &crtc in &res.crtcs {
            if let Ok(c_cookie) = conn.randr_get_crtc_info(crtc, res.config_timestamp)
                && let Ok(info) = c_cookie.reply()
                && info.width > 0
                && info.height > 0
            {
                let x0 = info.x as i32;
                let y0 = info.y as i32;
                let x1 = x0 + info.width as i32;
                let y1 = y0 + info.height as i32;
                if px >= x0 && px < x1 && py >= y0 && py < y1 {
                    target_rect = Some((idx, x0, y0, info.width, info.height));
                    break;
                }
                if target_rect.is_none() {
                    target_rect = Some((idx, x0, y0, info.width, info.height));
                }
                idx += 1;
            }
        }
    }

    let (display_index, ox, oy, mw, mh) = target_rect.unwrap_or((0, 0, 0, root_w, root_h));
    let x16 = ox.clamp(0, i16::MAX as i32) as i16;
    let y16 = oy.clamp(0, i16::MAX as i32) as i16;
    let cap_w = mw.min(root_w.saturating_sub(x16.max(0) as u16));
    let cap_h = mh.min(root_h.saturating_sub(y16.max(0) as u16));
    if cap_w == 0 || cap_h == 0 {
        return Err("X11 active monitor has zero dimensions".to_string());
    }

    let reply = conn
        .get_image(ImageFormat::Z_PIXMAP, root, x16, y16, cap_w, cap_h, !0)
        .map_err(|e| format!("X11 GetImage: {e}"))?
        .reply()
        .map_err(|e| format!("X11 GetImage reply: {e}"))?;

    let bpp = reply.data.len() / ((cap_w as usize) * (cap_h as usize));
    if bpp < 3 {
        return Err(format!("unsupported X11 pixel depth (bpp={bpp})"));
    }

    let mut rgba = Vec::with_capacity((cap_w as usize) * (cap_h as usize) * 4);
    for chunk in reply.data.chunks_exact(bpp) {
        // Standard X11 ZPixmap 24/32-bit little-endian is BGRX / BGRA.
        rgba.push(chunk[2]);
        rgba.push(chunk[1]);
        rgba.push(chunk[0]);
        rgba.push(255);
    }

    let scale = hint
        .map(|h| h.scale_factor)
        .filter(|s| s.is_finite() && *s > 0.25)
        .unwrap_or(1.0);
    Ok(CapturedMonitor {
        display_index,
        origin_x: ox,
        origin_y: oy,
        width_px: cap_w as u32,
        height_px: cap_h as u32,
        scale_factor: scale,
        rgba,
    })
}
