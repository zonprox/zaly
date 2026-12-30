//! Real mic test: capture 5 Opus packets then stop.
//! Run: cargo run -p zalo-media --example audio_probe
use std::time::Duration;
use zalo_media::audio::AudioEngine;

fn main() {
    let mut eng = AudioEngine::start("default", "default").expect("audio engine");
    let captured = eng.take_captured().expect("captured");
    for i in 0..5 {
        match captured.recv_timeout(Duration::from_secs(3)) {
            Ok(p) => println!("packet {i}: {} bytes", p.len()),
            Err(e) => {
                println!("recv error: {e}");
                break;
            }
        }
    }
    eng.stop();
    println!("done");
}
