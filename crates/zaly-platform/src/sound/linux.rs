//! Linux audio playback via PipeWire / PulseAudio / ALSA / GStreamer / FFmpeg CLI players.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use tracing::debug;

use super::{
    AudioRole, SoundPlaybackState, is_valid_local_audio_file, ring_should_continue,
    spawn_player_with_role, track_oneshot_child,
};

pub fn play_oneshot(file: &Path, state: &Arc<SoundPlaybackState>) {
    if !is_valid_local_audio_file(file) {
        return;
    }
    match spawn_player_with_role(file, AudioRole::Notification) {
        Some(child) => track_oneshot_child(state, child),
        None => debug!("[shell] no audio player available or failed to spawn — skipping sound"),
    }
}

pub fn play_preview(file: &Path, state: &Arc<SoundPlaybackState>) {
    if let Ok(mut g) = state.preview_child.lock()
        && let Some(mut prev) = g.take()
    {
        let _ = prev.kill();
        let _ = prev.wait();
    }
    if let Some(child) = spawn_player_with_role(file, AudioRole::Media)
        && let Ok(mut g) = state.preview_child.lock()
    {
        if let Some(mut prev) = g.take() {
            let _ = prev.kill();
            let _ = prev.wait();
        }
        *g = Some(child);
    }
}

pub fn start_ringtone_loop(file: PathBuf, state: Arc<SoundPlaybackState>, generation: u64) {
    let _ = std::thread::Builder::new()
        .name("zaly-linux-ringtone".into())
        .spawn(move || {
            while ring_should_continue(&state, generation) {
                let Some(mut child) = spawn_player_with_role(&file, AudioRole::Ringtone) else {
                    break;
                };
                if let Ok(mut g) = state.ring_child.lock() {
                    if !ring_should_continue(&state, generation) {
                        drop(g);
                        let _ = child.kill();
                        let _ = child.wait();
                        return;
                    }
                    if let Some((_, mut prev)) = g.take() {
                        let _ = prev.kill();
                        let _ = prev.wait();
                    }
                    *g = Some((generation, child));
                } else {
                    let _ = child.kill();
                    let _ = child.wait();
                    return;
                }
                loop {
                    if !ring_should_continue(&state, generation) {
                        if let Ok(mut g) = state.ring_child.lock()
                            && g.as_ref().is_some_and(|(gen_id, _)| *gen_id == generation)
                            && let Some((_, mut c)) = g.take()
                        {
                            let _ = c.kill();
                            let _ = c.wait();
                        }
                        return;
                    }
                    let finished = if let Ok(mut g) = state.ring_child.lock() {
                        match g.as_mut() {
                            Some((gen_id, c)) if *gen_id == generation => {
                                matches!(c.try_wait(), Ok(Some(_)) | Err(_))
                            }
                            _ => true,
                        }
                    } else {
                        true
                    };
                    if finished {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(120));
                }
                for _ in 0..8 {
                    if !ring_should_continue(&state, generation) {
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
        });
}
