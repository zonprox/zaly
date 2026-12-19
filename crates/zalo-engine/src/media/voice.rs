//! Voice message packet preparation (WAV PCM16 -> 16 kHz mono Opus frames).

use std::path::Path;

use zalo_domain::events::DomainEvent;

use super::upload::upload_id;
use super::{MAX_VOICE_BYTES, UPLOAD_CAPTURE_TODO};
use crate::context::EngineContext;

pub(crate) async fn send_voice(
    ctx: &EngineContext,
    thread_id: &str,
    path: &str,
) -> Result<String, String> {
    let src_owned = std::path::PathBuf::from(path);
    let packets = tokio::task::spawn_blocking(move || prepare_voice_packets(&src_owned))
        .await
        .map_err(|e| format!("voice encode worker failed: {e}"))??;
    let up_id = upload_id(thread_id);
    let total = packets.len() as i64;
    for (i, _) in packets.iter().enumerate() {
        ctx.emit(DomainEvent::UploadProgress {
            file_id: up_id.clone(),
            uploaded: (i + 1) as i64,
            total,
        });
    }
    let _ = packets;
    Err(UPLOAD_CAPTURE_TODO.into())
}

/// Prepare 16 kHz mono Opus packets from a local voice file (`.wav` or `.opus`/`.ogg`).
pub fn prepare_voice_packets(path: &Path) -> Result<Vec<Vec<u8>>, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "opus" | "ogg" => {
            let md = std::fs::metadata(path).map_err(|e| format!("failed to read file: {e}"))?;
            if md.len() == 0 || md.len() > MAX_VOICE_BYTES {
                return Err("voice file is empty or too large".into());
            }
            Ok(Vec::new())
        }
        "wav" => encode_wav_to_opus(path),
        _ => Err(
            "voice only accepts .wav (PCM) or .opus/.ogg; other formats require ffmpeg (TODO)"
                .into(),
        ),
    }
}

fn encode_wav_to_opus(path: &Path) -> Result<Vec<Vec<u8>>, String> {
    use std::io::Read as _;

    let max_bytes = MAX_VOICE_BYTES + 44;
    let md = std::fs::metadata(path).map_err(|e| format!("failed to read file: {e}"))?;
    if !md.is_file() {
        return Err("path is not a regular file".into());
    }
    if md.len() > max_bytes {
        return Err("voice file is too large".into());
    }
    let file = std::fs::File::open(path).map_err(|e| format!("failed to read file: {e}"))?;
    let mut bytes = Vec::with_capacity(md.len().min(max_bytes) as usize);
    file.take(max_bytes + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("failed to read file: {e}"))?;
    if bytes.len() > max_bytes as usize {
        return Err("voice file is too large".into());
    }
    let (pcm_mono, rate) = parse_wav_mono16(&bytes)?;
    if pcm_mono.is_empty() {
        return Err("voice file is empty".into());
    }
    let float_in: Vec<f32> = pcm_mono.iter().map(|s| *s as f32 / 32768.0).collect();
    let resampled = zalo_media::audio::resample_linear(&float_in, rate, 16000);
    let pcm16: Vec<i16> = resampled
        .iter()
        .map(|s| (s.clamp(-1.0, 1.0) * 32767.0) as i16)
        .collect();
    let mut enc = zalo_media::audio::OpusEncoder::new().map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for frame in pcm16.chunks(zalo_media::audio::FRAME_SAMPLES) {
        let mut buf = [0i16; zalo_media::audio::FRAME_SAMPLES];
        buf[..frame.len()].copy_from_slice(frame);
        out.push(enc.encode(&buf).map_err(|e| e.to_string())?);
    }
    if out.is_empty() {
        return Err("voice file is empty".into());
    }
    Ok(out)
}

pub(crate) fn parse_wav_mono16(bytes: &[u8]) -> Result<(Vec<i16>, u32), String> {
    if bytes.len() < 44 {
        return Err("not a WAV PCM16 file".into());
    }
    if &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("not a WAV PCM16 file".into());
    }
    let channels = u16::from_le_bytes([bytes[22], bytes[23]]);
    let rate = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]);
    let bits = u16::from_le_bytes([bytes[34], bytes[35]]);
    if bits != 16 || (channels != 1 && channels != 2) {
        return Err("only WAV PCM16 mono/stereo is supported".into());
    }
    if !(8_000..=192_000).contains(&rate) {
        return Err("unsupported WAV sample rate (expected 8000..=192000 Hz)".into());
    }
    if &bytes[36..40] != b"data" {
        return Err("WAV is missing data chunk".into());
    }
    let data_len = u32::from_le_bytes([bytes[40], bytes[41], bytes[42], bytes[43]]) as usize;
    let start = 44usize;
    let end = start.saturating_add(data_len).min(bytes.len());
    if end <= start {
        return Err("voice file is empty".into());
    }
    let raw = &bytes[start..end];
    let mut mono = Vec::with_capacity(raw.len() / (2 * channels as usize));
    if channels == 1 {
        for c in raw.as_chunks::<2>().0 {
            mono.push(i16::from_le_bytes([c[0], c[1]]));
        }
    } else {
        for c in raw.as_chunks::<4>().0 {
            let l = i16::from_le_bytes([c[0], c[1]]) as i32;
            let r = i16::from_le_bytes([c[2], c[3]]) as i32;
            mono.push(((l + r) / 2) as i16);
        }
    }
    Ok((mono, rate))
}
