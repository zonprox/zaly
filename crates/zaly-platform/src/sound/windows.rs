//! Windows audio playback via Windows Multimedia MCI (`winmm.dll`, zero console windows).

#![allow(unsafe_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use super::{SoundPlaybackState, ring_should_continue};

#[link(name = "winmm")]
unsafe extern "system" {
    fn mciSendStringW(
        lpsz_command: *const u16,
        lpsz_return_string: *mut u16,
        cch_return: u32,
        hwnd_callback: *mut core::ffi::c_void,
    ) -> u32;
}

fn mci_send(cmd: &str) -> (u32, String) {
    let wide: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
    let mut buf = [0u16; 128];
    // SAFETY: `wide` is NUL-terminated UTF-16, `buf` is a valid mutable 128-u16 stack buffer
    // matching `cch_return = buf.len() as u32`, and `hwnd_callback` is null.
    let rc = unsafe {
        mciSendStringW(
            wide.as_ptr(),
            buf.as_mut_ptr(),
            buf.len() as u32,
            core::ptr::null_mut(),
        )
    };
    let nul = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let text = String::from_utf16_lossy(&buf[..nul]);
    (rc, text)
}

fn sanitize_mci_path(file: &Path) -> String {
    file.to_string_lossy().replace('"', "")
}

/// Play MP3/WAV via `winmm.dll` MCI. Runs open + play + poll + close on the same thread for
/// MCI thread-affinity safety.
fn play_blocking_until(
    file: &Path,
    state: &SoundPlaybackState,
    should_continue: impl Fn() -> bool,
) -> bool {
    let alias = format!("zaly_snd_{}", state.mci_seq.fetch_add(1, Ordering::Relaxed));
    let path = sanitize_mci_path(file);
    let open_cmd = format!("open \"{path}\" type mpegvideo alias {alias}");
    if mci_send(&open_cmd).0 != 0 {
        let fallback_open = format!("open \"{path}\" alias {alias}");
        if mci_send(&fallback_open).0 != 0 {
            return false;
        }
    }
    let play_cmd = format!("play {alias}");
    if mci_send(&play_cmd).0 != 0 {
        let _ = mci_send(&format!("close {alias}"));
        return false;
    }
    let status_cmd = format!("status {alias} mode");
    loop {
        if !should_continue() {
            let _ = mci_send(&format!("stop {alias}"));
            break;
        }
        let (rc, mode) = mci_send(&status_cmd);
        if rc != 0 || !mode.trim().eq_ignore_ascii_case("playing") {
            break;
        }
        std::thread::sleep(Duration::from_millis(80));
    }
    let _ = mci_send(&format!("close {alias}"));
    true
}

pub fn play_oneshot(file: &Path, state: &Arc<SoundPlaybackState>) {
    let file = file.to_path_buf();
    let state = Arc::clone(state);
    let _ = std::thread::Builder::new()
        .name("zaly-win-sound".into())
        .spawn(move || {
            let start = std::time::Instant::now();
            let _ =
                play_blocking_until(&file, &state, || start.elapsed() < Duration::from_secs(12));
        });
}

pub fn play_preview(file: &Path, state: &Arc<SoundPlaybackState>) {
    let generation = state.preview_gen.fetch_add(1, Ordering::SeqCst) + 1;
    state.preview_active.store(true, Ordering::SeqCst);
    let file = file.to_path_buf();
    let state_bg = Arc::clone(state);
    let spawned = std::thread::Builder::new()
        .name("zaly-win-preview".into())
        .spawn(move || {
            let _ = play_blocking_until(&file, &state_bg, || {
                state_bg.preview_gen.load(Ordering::SeqCst) == generation
            });
            if state_bg.preview_gen.load(Ordering::SeqCst) == generation {
                state_bg.preview_active.store(false, Ordering::SeqCst);
            }
        });
    if spawned.is_err() && state.preview_gen.load(Ordering::SeqCst) == generation {
        state.preview_active.store(false, Ordering::SeqCst);
    }
}

pub fn start_ringtone_loop(file: PathBuf, state: Arc<SoundPlaybackState>, generation: u64) {
    let _ = std::thread::Builder::new()
        .name("zaly-win-ringtone".into())
        .spawn(move || {
            while ring_should_continue(&state, generation) {
                if !play_blocking_until(&file, &state, || ring_should_continue(&state, generation))
                {
                    break;
                }
                for _ in 0..8 {
                    if !ring_should_continue(&state, generation) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        });
}
