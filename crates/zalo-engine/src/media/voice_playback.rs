//! Voice playback preparation: authenticated download, optional E2EE AES decryption,
//! magic-byte container sniffing, private `0600` temp storage, and in-process WAV decoding.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use zalo_domain::model::PreparedVoiceAudio;
use zalo_protocol::crypto::{decrypt_media_e2ee, parse_media_e2ee_params};

use super::{MAX_VOICE_BYTES, nonce, photo_host_allowed};
use crate::context::EngineContext;

/// Safety cap for inbound voice downloads (2x standard 5 MiB outbound voice limit).
const MAX_DOWNLOAD_VOICE_BYTES: usize = (MAX_VOICE_BYTES as usize) * 2;
const VOICE_TMP_DIR_NAME: &str = "voice-tmp";

/// Sniff audio container format by magic bytes (returns canonical lowercase extension).
pub fn sniff_audio_format(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        return Some("wav");
    }
    if bytes.len() >= 4 && &bytes[0..4] == b"OggS" {
        return Some("ogg");
    }
    if bytes.len() >= 4 && &bytes[0..4] == b"fLaC" {
        return Some("flac");
    }
    if bytes.len() >= 5 && &bytes[0..5] == b"#!AMR" {
        return Some("amr");
    }
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        return Some("m4a");
    }
    if bytes.len() >= 4 && &bytes[0..4] == b"\x1A\x45\xDF\xA3" {
        return Some("webm");
    }
    if bytes.len() >= 3 && &bytes[0..3] == b"ID3" {
        return Some("mp3");
    }
    if bytes.len() >= 2 && bytes[0] == 0xFF && (bytes[1] & 0xE0) == 0xE0 {
        return Some("mp3");
    }
    None
}

/// Compute WAV duration in seconds by walking RIFF chunks (`fmt ` + `data`),
/// handling optional metadata chunks such as `LIST`/`INFO`.
pub fn wav_duration_secs(bytes: &[u8]) -> Option<f64> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut byte_rate: Option<u32> = None;
    let mut data_size: Option<u32> = None;
    let mut pos = 12usize;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let chunk_len = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        let data_start = pos + 8;
        if id == b"fmt " && chunk_len >= 16 && data_start + 12 <= bytes.len() {
            let br = u32::from_le_bytes([
                bytes[data_start + 8],
                bytes[data_start + 9],
                bytes[data_start + 10],
                bytes[data_start + 11],
            ]);
            if br > 0 {
                byte_rate = Some(br);
            }
        } else if id == b"data" {
            let avail = bytes.len().saturating_sub(data_start);
            let effective = if chunk_len == 0 || chunk_len == u32::MAX as usize {
                avail
            } else {
                chunk_len.min(avail)
            };
            data_size = Some(effective as u32);
        }
        if byte_rate.is_some() && data_size.is_some() {
            break;
        }
        // RIFF chunks are word-aligned (padded to even size).
        let step = chunk_len.saturating_add(chunk_len & 1);
        pos = match data_start.checked_add(step) {
            Some(next) if next > pos => next,
            _ => break,
        };
    }
    let br = byte_rate?;
    let ds = data_size?;
    (br > 0 && ds > 0).then(|| f64::from(ds) / f64::from(br))
}

fn ensure_private_dir(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("failed to create voice temp dir: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

/// Create a private (`0600` on Unix) temporary file in `dir` and write `bytes`.
pub fn write_private_temp_file(
    dir: &Path,
    prefix: &str,
    ext: &str,
    bytes: &[u8],
) -> Result<PathBuf, String> {
    ensure_private_dir(dir)?;
    let safe_ext: String = ext
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(8)
        .collect();
    let ext_part = if safe_ext.is_empty() {
        "bin"
    } else {
        safe_ext.as_str()
    };
    let path = dir.join(format!("{prefix}-{}.{ext_part}", nonce()));
    let mut opts = std::fs::OpenOptions::new();
    opts.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(&path)
        .map_err(|e| format!("failed to create private voice temp file: {e}"))?;
    if let Err(e) = file.write_all(bytes) {
        let _ = std::fs::remove_file(&path);
        return Err(format!("failed to write voice temp file: {e}"));
    }
    Ok(path)
}

fn prepare_voice_bytes_to_temp(
    plain_bytes: &[u8],
    fallback_ext: &str,
    tmp_dir: &Path,
) -> Result<PreparedVoiceAudio, String> {
    let ext = sniff_audio_format(plain_bytes).unwrap_or(fallback_ext);
    let decoded = zalo_media::decode_voice_to_wav(plain_bytes, Some(ext))
        .map_err(|e| format!("failed to decode voice audio: {e}"))?;
    let wav_path = write_private_temp_file(tmp_dir, "voice-pcm", "wav", &decoded.wav_bytes)?;
    Ok(PreparedVoiceAudio {
        path: wav_path,
        ext: "wav".into(),
        duration_secs: Some(decoded.duration_secs),
        is_temp: true,
    })
}

fn url_fallback_ext(url_path: &str) -> &'static str {
    let ext = url_path
        .rsplit_once('.')
        .map(|(_, e)| e.split(['?', '#']).next().unwrap_or(""))
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "wav" => "wav",
        "ogg" | "opus" => "ogg",
        "mp3" => "mp3",
        "flac" => "flac",
        "amr" => "amr",
        "webm" => "webm",
        _ => "m4a",
    }
}

/// Download a voice message, decrypt E2EE payload when encryption metadata is present,
/// sniff container format by magic bytes, and prepare a private `0600` local WAV file
/// using in-process decoding (`symphonia` + `opus`) off the UI thread.
pub(crate) async fn prepare_voice_audio(
    ctx: &EngineContext,
    url: &str,
    raw_msg: &str,
) -> Result<PreparedVoiceAudio, String> {
    let url = url.trim();
    if url.is_empty() {
        return Err("voice audio URL is empty".into());
    }
    let parsed = url::Url::parse(url).map_err(|e| e.to_string())?;
    if parsed.scheme() != "https" {
        return Err("only https voice downloads are allowed".into());
    }
    if !photo_host_allowed(parsed.host_str().unwrap_or("")) {
        return Err("invalid voice audio host".into());
    }

    let guard = ctx.session_guard();
    let tmp_dir = ctx.try_account_thumbs_dir()?.join(VOICE_TMP_DIR_NAME);
    let send_cookies = super::is_zalo_cookie_host(parsed.host_str().unwrap_or(""));
    let cookie_hdr = if send_cookies {
        ctx.session_parts()
            .ok()
            .map(|p| p.cookies.trim().to_string())
            .unwrap_or_default()
    } else {
        String::new()
    };
    let client = ctx.http_pool.media_download()?;
    let mut req = client
        .get(parsed.clone())
        .timeout(Duration::from_secs(45))
        .header("Referer", "https://chat.zalo.me/")
        .header(
            "User-Agent",
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) ZaloPC/26.0 Chrome/126.0.0.0 Safari/537.36",
        );
    if !cookie_hdr.is_empty() {
        req = req.header("Cookie", cookie_hdr);
    }
    let resp = req.send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("voice download failed: HTTP {}", resp.status()));
    }
    if resp.url().scheme() != "https" || !photo_host_allowed(resp.url().host_str().unwrap_or("")) {
        return Err("voice download redirect violated HTTPS / host allowlist".into());
    }
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    let raw_bytes = super::download::read_bounded_response(resp, MAX_DOWNLOAD_VOICE_BYTES).await?;
    if raw_bytes.is_empty() {
        return Err("voice audio is empty".into());
    }
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }

    let e2ee_params = parse_media_e2ee_params(raw_msg);
    let fallback_ext = url_fallback_ext(parsed.path());

    let prepared = tokio::task::spawn_blocking(move || -> Result<PreparedVoiceAudio, String> {
        let plain_bytes = if let Some(params) = e2ee_params {
            decrypt_media_e2ee(&raw_bytes, &params)?
        } else {
            raw_bytes
        };

        prepare_voice_bytes_to_temp(&plain_bytes, fallback_ext, &tmp_dir)
    })
    .await
    .map_err(|e| e.to_string())??;

    if !ctx.check_session_guard(&guard) {
        cleanup_voice_temp(&prepared.path);
        return Err("session changed".into());
    }
    Ok(prepared)
}

/// Remove a single temporary voice playback file (only if located inside a `voice-tmp` directory).
pub fn cleanup_voice_temp(path: &Path) {
    let is_in_voice_tmp = path
        .parent()
        .and_then(|p| p.file_name())
        .is_some_and(|n| n == VOICE_TMP_DIR_NAME);
    if is_in_voice_tmp {
        let _ = std::fs::remove_file(path);
    }
}

/// Remove all stale voice playback temp files for the active account.
pub(crate) fn cleanup_stale_voice_temps(ctx: &EngineContext) {
    let Ok(thumbs) = ctx.try_account_thumbs_dir() else {
        return;
    };
    let tmp_dir = thumbs.join(VOICE_TMP_DIR_NAME);
    if tmp_dir.is_dir() {
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniff_audio_format_detects_major_containers() {
        assert_eq!(
            sniff_audio_format(b"RIFF\x24\x00\x00\x00WAVEfmt "),
            Some("wav")
        );
        assert_eq!(sniff_audio_format(b"OggS\x00\x02\x00\x00"), Some("ogg"));
        assert_eq!(
            sniff_audio_format(b"\x00\x00\x00\x18ftypM4A \x00\x00\x00\x00"),
            Some("m4a")
        );
        assert_eq!(sniff_audio_format(b"ID3\x03\x00\x00\x00"), Some("mp3"));
        assert_eq!(sniff_audio_format(b"\xFF\xFB\x90\x00"), Some("mp3"));
        assert_eq!(sniff_audio_format(b"fLaC\x00\x00\x00\x22"), Some("flac"));
        assert_eq!(sniff_audio_format(b"#!AMR\n"), Some("amr"));
        assert_eq!(sniff_audio_format(b"\x1A\x45\xDF\xA3\x9F"), Some("webm"));
        assert_eq!(sniff_audio_format(b"\x99\x88\x77\x66\x55\x44"), None);
    }

    #[test]
    fn wav_duration_secs_handles_standard_and_list_chunk_headers() {
        // 1 second of 16 kHz mono PCM16 => byte_rate = 32000, data_size = 32000
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&0u32.to_le_bytes()); // placeholder size
        wav.extend_from_slice(b"WAVE");
        // fmt chunk (16 bytes)
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&1u16.to_le_bytes()); // mono
        wav.extend_from_slice(&16000u32.to_le_bytes()); // sample rate
        wav.extend_from_slice(&32000u32.to_le_bytes()); // byte rate
        wav.extend_from_slice(&2u16.to_le_bytes()); // block align
        wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
        // LIST metadata chunk (odd length 5 -> padded by 1 byte)
        wav.extend_from_slice(b"LIST");
        wav.extend_from_slice(&5u32.to_le_bytes());
        wav.extend_from_slice(b"INFO!");
        wav.push(0); // word-align pad
        // data chunk (0.5 seconds = 16000 bytes)
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&16000u32.to_le_bytes());
        wav.resize(wav.len() + 16000, 0);

        let dur = wav_duration_secs(&wav).expect("duration parsed");
        assert!((dur - 0.5).abs() < 1e-6);
    }

    #[test]
    fn write_private_temp_file_sets_0600_and_cleanup_scopes_to_voice_tmp() {
        let base = std::env::temp_dir().join(format!("zaly-voice-test-{}", nonce()));
        let vdir = base.join(VOICE_TMP_DIR_NAME);
        let f = write_private_temp_file(&vdir, "test", "wav", b"RIFF1234WAVE").expect("written");
        assert!(f.is_file());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&f).expect("meta").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Cleanup removes files inside voice-tmp
        cleanup_voice_temp(&f);
        assert!(!f.exists());

        // Cleanup refuses to delete files outside voice-tmp
        let outside = base.join("keep.txt");
        std::fs::write(&outside, b"keep").expect("write outside");
        cleanup_voice_temp(&outside);
        assert!(outside.exists());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn prepare_voice_bytes_to_temp_handles_wav_and_non_wav_fallback() {
        let base = std::env::temp_dir().join(format!("zaly-voice-prep-{}", nonce()));
        let vdir = base.join(VOICE_TMP_DIR_NAME);

        // 1. Direct WAV fast-path with accurate duration
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36u32 + 16_000).to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&16_000u32.to_le_bytes());
        wav.extend_from_slice(&32_000u32.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&16_000u32.to_le_bytes());
        wav.resize(wav.len() + 16_000, 0);

        let prepared_wav = prepare_voice_bytes_to_temp(&wav, "m4a", &vdir).expect("prepared wav");
        assert_eq!(prepared_wav.ext, "wav");
        assert!(prepared_wav.is_temp);
        assert!(prepared_wav.path.is_file());
        assert!((prepared_wav.duration_secs.expect("duration") - 0.5).abs() < 1e-6);

        // 2. Unrecognized or undecodable payload fails closed without writing raw unvalidated files
        let err = prepare_voice_bytes_to_temp(b"#!AMR\n\x00\x01\x02", "m4a", &vdir)
            .expect_err("undecodable payload must fail closed");
        assert!(
            err.contains("failed to decode voice audio"),
            "unexpected error: {err}"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn e2ee_ogg_opus_decrypts_and_decodes_to_0600_wav_without_ffmpeg() {
        // AES-256-CBC (key = 0x42 * 32, iv = 0x11 * 16) encrypting a 5-frame (100 ms) OGG-Opus stream.
        const ENCRYPTED_OGG_OPUS: [u8; 144] = [
            0x9b, 0x7f, 0xf0, 0x9d, 0x88, 0x99, 0xbe, 0x60, 0xd6, 0x32, 0x38, 0x07, 0xc2, 0x86,
            0x8c, 0xd2, 0x80, 0x1c, 0x69, 0x3b, 0x15, 0x86, 0x81, 0xec, 0x84, 0xff, 0xfa, 0xb6,
            0x69, 0xbf, 0x20, 0x81, 0xaa, 0x62, 0x4f, 0xf6, 0xff, 0x10, 0x32, 0x0f, 0x3a, 0x61,
            0x34, 0xc6, 0x5e, 0x93, 0x23, 0x61, 0x3b, 0xb1, 0xdf, 0x38, 0x90, 0x43, 0x7a, 0xb2,
            0x1c, 0xc0, 0x38, 0xd7, 0xfe, 0x4a, 0xf3, 0xce, 0x44, 0x01, 0x90, 0xe3, 0xa7, 0x4d,
            0x99, 0xd4, 0x02, 0x0c, 0x0c, 0xcd, 0xc9, 0xe1, 0x44, 0xe4, 0x71, 0xae, 0x89, 0xe5,
            0x4c, 0xc3, 0xf9, 0xad, 0xf0, 0x73, 0x18, 0x9b, 0x84, 0x53, 0x0b, 0x22, 0x76, 0x8e,
            0xcb, 0xbd, 0xe6, 0x58, 0x56, 0xf6, 0xf5, 0xfb, 0x9f, 0x52, 0xdc, 0x08, 0xea, 0x76,
            0x19, 0xa5, 0x66, 0xc6, 0x84, 0xc1, 0x9b, 0xdb, 0x9b, 0xdc, 0x2f, 0x54, 0xe4, 0x0e,
            0xc2, 0xd8, 0x58, 0x4b, 0x3a, 0x66, 0x09, 0x21, 0x88, 0xe4, 0xb6, 0xd3, 0x65, 0xf1,
            0x42, 0xf9, 0xd1, 0x26,
        ];
        let raw_msg = format!(
            r#"{{"params":"{{\"fileKey\":\"{}\",\"iv\":\"{}\"}}"}}"#,
            "42".repeat(32),
            "11".repeat(16)
        );
        let params = parse_media_e2ee_params(&raw_msg).expect("e2ee params parsed");
        assert!(sniff_audio_format(&ENCRYPTED_OGG_OPUS).is_none());

        let plain_ogg = decrypt_media_e2ee(&ENCRYPTED_OGG_OPUS, &params).expect("e2ee decrypted");
        assert_eq!(sniff_audio_format(&plain_ogg), Some("ogg"));

        let base = std::env::temp_dir().join(format!("zaly-voice-e2ee-{}", nonce()));
        let vdir = base.join(VOICE_TMP_DIR_NAME);
        let prepared = prepare_voice_bytes_to_temp(&plain_ogg, "m4a", &vdir)
            .expect("ogg decoded in-process to temp wav");
        assert_eq!(prepared.ext, "wav");
        assert!(prepared.is_temp);
        assert!(prepared.path.is_file());
        assert!(
            prepared
                .path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("voice-pcm-") && n.ends_with(".wav"))
        );
        let dur = prepared.duration_secs.expect("duration computed");
        assert!((dur - 0.1).abs() < 1e-6, "expected 0.1s, got {dur}");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&prepared.path)
                .expect("meta")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }

        let wav_bytes = std::fs::read(&prepared.path).expect("read temp wav");
        assert_eq!(&wav_bytes[0..4], b"RIFF");
        assert_eq!(&wav_bytes[8..12], b"WAVE");
        // 0.1s @ 48 kHz mono PCM16 = 4800 samples = 9600 bytes + 44-byte header
        assert_eq!(wav_bytes.len(), 44 + 4800 * 2);

        cleanup_voice_temp(&prepared.path);
        assert!(!prepared.path.exists());
        let _ = std::fs::remove_dir_all(&base);
    }
}
