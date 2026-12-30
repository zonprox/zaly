//! In-process voice message decoding (`symphonia` container demux + AAC/MP3/WAV/PCM
//! decoding, paired with `opus` for OGG-Opus streams) into canonical PCM16 LE WAV bytes.

use std::io::Cursor;

use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::codecs::audio::well_known::CODEC_ID_OPUS;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

use crate::error::MediaError;

/// Maximum accepted compressed voice input size (10 MiB).
pub const MAX_VOICE_INPUT_BYTES: usize = 10 * 1024 * 1024;
/// Maximum accepted decoded voice duration (10 minutes).
pub const MAX_VOICE_DURATION_SECS: u64 = 600;
/// Maximum accepted decoded PCM16 WAV output size (128 MiB).
pub const MAX_VOICE_WAV_BYTES: usize = 128 * 1024 * 1024;
/// Maximum tolerated corrupt packet / decode errors before aborting.
const MAX_VOICE_PACKET_ERRORS: usize = 64;
/// Maximum total demuxed packets processed for a single voice message.
const MAX_VOICE_TOTAL_PACKETS: usize = 65_536;
/// Maximum consecutive/total skipped, wrong-track, empty, or zero-sample packets before aborting.
const MAX_VOICE_SKIPPED_OR_EMPTY_PACKETS: usize = 512;
/// Maximum Opus frame size per channel (120 ms @ 48 kHz).
const OPUS_MAX_FRAME_SAMPLES_PER_CH: usize = 5760;
/// Canonical Opus output sample rate in Hz.
const OPUS_SAMPLE_RATE: u32 = 48_000;
/// Canonical RIFF/WAVE PCM16 header length in bytes.
const WAV_HEADER_BYTES: usize = 44;

/// Decoded voice payload serialized as canonical PCM16 little-endian RIFF/WAVE.
#[derive(Debug, Clone, PartialEq)]
pub struct DecodedVoiceWav {
    pub wav_bytes: Vec<u8>,
    pub duration_secs: f64,
    pub sample_rate: u32,
    pub channels: u16,
}

/// Decode a compressed voice message (`m4a`/AAC, `mp3`, `ogg`/Opus, `wav`/PCM) in-process
/// into canonical PCM16 LE WAV bytes with strict input/duration/memory bounds.
pub fn decode_voice_to_wav(
    bytes: &[u8],
    hint_ext: Option<&str>,
) -> Result<DecodedVoiceWav, MediaError> {
    if bytes.is_empty() {
        return Err(MediaError::Message("voice input is empty".into()));
    }
    if bytes.len() > MAX_VOICE_INPUT_BYTES {
        return Err(MediaError::Message(format!(
            "voice input exceeds {} byte limit",
            MAX_VOICE_INPUT_BYTES
        )));
    }

    let mut hint = Hint::new();
    if let Some(ext) = hint_ext.map(str::trim).filter(|s| !s.is_empty()) {
        hint.with_extension(ext);
    }

    let mss = MediaSourceStream::new(Box::new(Cursor::new(bytes.to_vec())), Default::default());
    let mut format = symphonia::default::get_probe()
        .probe(
            &hint,
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(|e| MediaError::Message(format!("voice container probe failed: {e}")))?;

    let track = format
        .default_track(TrackType::Audio)
        .ok_or_else(|| MediaError::Message("voice container has no audio track".into()))?;
    let track_id = track.id;
    let audio_params = track
        .codec_params
        .as_ref()
        .and_then(|cp| cp.audio())
        .cloned()
        .ok_or_else(|| MediaError::Message("voice track has no audio codec parameters".into()))?;

    let (samples, sample_rate, channels) = if audio_params.codec == CODEC_ID_OPUS {
        decode_opus_track(format.as_mut(), track_id, &audio_params)?
    } else {
        decode_symphonia_track(format.as_mut(), track_id, &audio_params)?
    };

    if samples.is_empty() {
        return Err(MediaError::Message(
            "voice audio contains no decoded samples".into(),
        ));
    }

    let wav_bytes = serialize_pcm16_wav(&samples, sample_rate, channels)?;
    let frames = samples.len() / usize::from(channels);
    let duration_secs = frames as f64 / f64::from(sample_rate);

    Ok(DecodedVoiceWav {
        wav_bytes,
        duration_secs,
        sample_rate,
        channels,
    })
}

fn max_pcm_samples(sample_rate: u32, channels: u16) -> Result<usize, MediaError> {
    let max_dur_secs = usize::try_from(MAX_VOICE_DURATION_SECS)
        .map_err(|_| MediaError::Message("voice duration limit overflow".into()))?;
    let max_by_duration = max_dur_secs
        .checked_mul(sample_rate as usize)
        .and_then(|n| n.checked_mul(usize::from(channels)))
        .ok_or_else(|| MediaError::Message("voice sample limit overflow".into()))?;
    let max_by_wav_bytes = (MAX_VOICE_WAV_BYTES.saturating_sub(WAV_HEADER_BYTES)) / 2;
    Ok(max_by_duration.min(max_by_wav_bytes))
}

fn decode_opus_track(
    format: &mut dyn FormatReader,
    track_id: u32,
    audio_params: &symphonia::core::codecs::audio::AudioCodecParameters,
) -> Result<(Vec<i16>, u32, u16), MediaError> {
    let extra = audio_params
        .extra_data
        .as_deref()
        .ok_or_else(|| MediaError::Message("opus stream missing OpusHead extra_data".into()))?;
    if extra.len() < 19 || &extra[..8] != b"OpusHead" {
        return Err(MediaError::Message("invalid OpusHead header".into()));
    }

    let channel_count = extra[9];
    let opus_channels = match channel_count {
        1 => opus::Channels::Mono,
        2 => opus::Channels::Stereo,
        _ => {
            return Err(MediaError::Message(format!(
                "unsupported opus channel count: {channel_count}"
            )));
        }
    };
    let channels = u16::from(channel_count);
    let pre_skip_frames = u16::from_le_bytes([extra[10], extra[11]]);
    let mut remaining_pre_skip = usize::from(pre_skip_frames)
        .checked_mul(usize::from(channels))
        .ok_or_else(|| MediaError::Message("opus pre_skip overflow".into()))?;

    let scratch_len = OPUS_MAX_FRAME_SAMPLES_PER_CH
        .checked_mul(usize::from(channels))
        .ok_or_else(|| MediaError::Message("opus buffer size overflow".into()))?;
    let mut scratch = vec![0i16; scratch_len];
    let mut decoder = opus::Decoder::new(OPUS_SAMPLE_RATE, opus_channels)?;

    let sample_limit = max_pcm_samples(OPUS_SAMPLE_RATE, channels)?;
    let mut samples: Vec<i16> = Vec::new();
    let mut packet_errors = 0usize;
    let mut total_packets = 0usize;
    let mut skipped_or_empty = 0usize;

    loop {
        total_packets += 1;
        if total_packets > MAX_VOICE_TOTAL_PACKETS {
            return Err(MediaError::Message(
                "voice opus stream exceeds maximum packet count".into(),
            ));
        }
        let packet = match format.next_packet() {
            Ok(Some(pkt)) => pkt,
            Ok(None) => break,
            Err(SymphoniaError::IoError(err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(SymphoniaError::ResetRequired) => {
                return Err(MediaError::Message(
                    "chained opus stream reset is not supported".into(),
                ));
            }
            Err(err) => {
                packet_errors += 1;
                if packet_errors > MAX_VOICE_PACKET_ERRORS {
                    return Err(MediaError::Message(format!(
                        "too many opus demux errors: {err}"
                    )));
                }
                continue;
            }
        };

        if packet.track_id != track_id || packet.data.is_empty() {
            skipped_or_empty += 1;
            if skipped_or_empty > MAX_VOICE_SKIPPED_OR_EMPTY_PACKETS {
                return Err(MediaError::Message(
                    "voice opus stream has too many skipped or empty packets".into(),
                ));
            }
            continue;
        }

        let decoded_frames = match decoder.decode(&packet.data, &mut scratch, false) {
            Ok(frames) => frames,
            Err(err) => {
                packet_errors += 1;
                if packet_errors > MAX_VOICE_PACKET_ERRORS {
                    return Err(MediaError::Message(format!(
                        "too many opus decode errors: {err}"
                    )));
                }
                continue;
            }
        };

        let decoded_samples = decoded_frames
            .checked_mul(usize::from(channels))
            .ok_or_else(|| MediaError::Message("opus decoded sample count overflow".into()))?;
        let pcm_slice = scratch.get(..decoded_samples).ok_or_else(|| {
            MediaError::Message("opus decoder returned out-of-bounds count".into())
        })?;

        let skip = remaining_pre_skip.min(pcm_slice.len());
        remaining_pre_skip -= skip;
        let kept = &pcm_slice[skip..];
        if kept.is_empty() {
            skipped_or_empty += 1;
            if skipped_or_empty > MAX_VOICE_SKIPPED_OR_EMPTY_PACKETS {
                return Err(MediaError::Message(
                    "voice opus stream has too many zero-sample packets".into(),
                ));
            }
            continue;
        }

        let next_len = samples
            .len()
            .checked_add(kept.len())
            .ok_or_else(|| MediaError::Message("voice sample buffer overflow".into()))?;
        if next_len > sample_limit {
            return Err(MediaError::Message(
                "voice audio exceeds maximum duration or WAV size limit".into(),
            ));
        }
        samples.extend_from_slice(kept);
    }

    Ok((samples, OPUS_SAMPLE_RATE, channels))
}

fn decode_symphonia_track(
    format: &mut dyn FormatReader,
    track_id: u32,
    audio_params: &symphonia::core::codecs::audio::AudioCodecParameters,
) -> Result<(Vec<i16>, u32, u16), MediaError> {
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(audio_params, &AudioDecoderOptions::default())
        .map_err(|e| MediaError::Message(format!("unsupported voice codec: {e}")))?;

    let mut samples: Vec<i16> = Vec::new();
    let mut scratch: Vec<i16> = Vec::new();
    let mut stream_spec: Option<(u32, u16, usize)> = None;
    let mut packet_errors = 0usize;
    let mut total_packets = 0usize;
    let mut skipped_or_empty = 0usize;

    loop {
        total_packets += 1;
        if total_packets > MAX_VOICE_TOTAL_PACKETS {
            return Err(MediaError::Message(
                "voice stream exceeds maximum packet count".into(),
            ));
        }
        let packet = match format.next_packet() {
            Ok(Some(pkt)) => pkt,
            Ok(None) => break,
            Err(SymphoniaError::IoError(err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(SymphoniaError::ResetRequired) => {
                return Err(MediaError::Message(
                    "voice stream reset is not supported".into(),
                ));
            }
            Err(err) => {
                packet_errors += 1;
                if packet_errors > MAX_VOICE_PACKET_ERRORS {
                    return Err(MediaError::Message(format!(
                        "too many voice demux errors: {err}"
                    )));
                }
                continue;
            }
        };

        if packet.track_id != track_id {
            skipped_or_empty += 1;
            if skipped_or_empty > MAX_VOICE_SKIPPED_OR_EMPTY_PACKETS {
                return Err(MediaError::Message(
                    "voice stream has too many non-audio packets".into(),
                ));
            }
            continue;
        }

        if packet.data.is_empty() {
            skipped_or_empty += 1;
            if skipped_or_empty > MAX_VOICE_SKIPPED_OR_EMPTY_PACKETS {
                return Err(MediaError::Message(
                    "voice stream has too many empty packets".into(),
                ));
            }
            continue;
        }

        let decoded = match decoder.decode(&packet) {
            Ok(buf) => buf,
            Err(err) => {
                if matches!(err, SymphoniaError::ResetRequired) {
                    return Err(MediaError::Message(
                        "voice decoder reset is not supported".into(),
                    ));
                }
                packet_errors += 1;
                if packet_errors > MAX_VOICE_PACKET_ERRORS {
                    return Err(MediaError::Message(format!(
                        "too many voice decode errors: {err}"
                    )));
                }
                continue;
            }
        };

        let spec = decoded.spec();
        let sr = spec.rate();
        let ch_count = spec.channels().count();
        if !(1..=192_000).contains(&sr) {
            return Err(MediaError::Message(format!(
                "unsupported voice sample rate: {sr}"
            )));
        }
        if !(1..=2).contains(&ch_count) {
            return Err(MediaError::Message(format!(
                "unsupported voice channel count: {ch_count}"
            )));
        }
        let ch = ch_count as u16;

        let sample_limit = match stream_spec {
            Some((exp_sr, exp_ch, limit)) => {
                if exp_sr != sr || exp_ch != ch {
                    return Err(MediaError::Message(
                        "mid-stream voice sample rate or channel change is not supported".into(),
                    ));
                }
                limit
            }
            None => {
                let limit = max_pcm_samples(sr, ch)?;
                stream_spec = Some((sr, ch, limit));
                limit
            }
        };

        scratch.clear();
        decoded.copy_to_vec_interleaved::<i16>(&mut scratch);
        if scratch.is_empty() {
            skipped_or_empty += 1;
            if skipped_or_empty > MAX_VOICE_SKIPPED_OR_EMPTY_PACKETS {
                return Err(MediaError::Message(
                    "voice stream has too many zero-sample packets".into(),
                ));
            }
            continue;
        }

        let next_len = samples
            .len()
            .checked_add(scratch.len())
            .ok_or_else(|| MediaError::Message("voice sample buffer overflow".into()))?;
        if next_len > sample_limit {
            return Err(MediaError::Message(
                "voice audio exceeds maximum duration or WAV size limit".into(),
            ));
        }
        samples.extend_from_slice(&scratch);
    }

    let (sample_rate, channels, _) = stream_spec
        .ok_or_else(|| MediaError::Message("voice audio contains no decoded samples".into()))?;
    Ok((samples, sample_rate, channels))
}

fn serialize_pcm16_wav(
    samples: &[i16],
    sample_rate: u32,
    channels: u16,
) -> Result<Vec<u8>, MediaError> {
    let data_bytes_len = samples
        .len()
        .checked_mul(2)
        .ok_or_else(|| MediaError::Message("voice WAV data size overflow".into()))?;
    let total_wav_bytes = WAV_HEADER_BYTES
        .checked_add(data_bytes_len)
        .ok_or_else(|| MediaError::Message("voice WAV total size overflow".into()))?;
    if total_wav_bytes > MAX_VOICE_WAV_BYTES {
        return Err(MediaError::Message(
            "voice WAV output exceeds 128 MiB safety cap".into(),
        ));
    }

    let data_size = u32::try_from(data_bytes_len)
        .map_err(|_| MediaError::Message("voice WAV chunk size overflow".into()))?;
    let riff_size = data_size
        .checked_add(36)
        .ok_or_else(|| MediaError::Message("voice RIFF chunk size overflow".into()))?;
    let block_align = channels
        .checked_mul(2)
        .ok_or_else(|| MediaError::Message("voice WAV block align overflow".into()))?;
    let byte_rate = sample_rate
        .checked_mul(u32::from(block_align))
        .ok_or_else(|| MediaError::Message("voice WAV byte rate overflow".into()))?;

    let mut out = Vec::with_capacity(total_wav_bytes);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_size.to_le_bytes());
    for &sample in samples {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_pcm16_wav(sample_rate: u32, channels: u16, samples: &[i16]) -> Vec<u8> {
        serialize_pcm16_wav(samples, sample_rate, channels).expect("valid test wav")
    }

    fn build_pcm_u8_wav(sample_rate: u32, channels: u16, sample_bytes: &[u8]) -> Vec<u8> {
        let data_size = u32::try_from(sample_bytes.len()).expect("len fits u32");
        let riff_size = data_size + 36;
        let block_align = channels;
        let byte_rate = sample_rate * u32::from(block_align);
        let mut out = Vec::with_capacity(44 + sample_bytes.len());
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&riff_size.to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&byte_rate.to_le_bytes());
        out.extend_from_slice(&block_align.to_le_bytes());
        out.extend_from_slice(&8u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_size.to_le_bytes());
        out.extend_from_slice(sample_bytes);
        out
    }

    fn ogg_crc32(data: &[u8]) -> u32 {
        let mut crc = 0u32;
        for &b in data {
            crc ^= u32::from(b) << 24;
            for _ in 0..8 {
                if (crc & 0x8000_0000) != 0 {
                    crc = (crc << 1) ^ 0x04c1_1db7;
                } else {
                    crc <<= 1;
                }
            }
        }
        crc
    }

    fn build_ogg_page(
        serial: u32,
        seq: u32,
        header_type: u8,
        granule_pos: u64,
        packets: &[&[u8]],
    ) -> Vec<u8> {
        let mut lacing = Vec::new();
        let mut body = Vec::new();
        for pkt in packets {
            let mut rem = pkt.len();
            while rem >= 255 {
                lacing.push(255u8);
                rem -= 255;
            }
            lacing.push(rem as u8);
            body.extend_from_slice(pkt);
        }

        let mut page = Vec::with_capacity(27 + lacing.len() + body.len());
        page.extend_from_slice(b"OggS");
        page.push(0); // stream_structure_version
        page.push(header_type);
        page.extend_from_slice(&granule_pos.to_le_bytes());
        page.extend_from_slice(&serial.to_le_bytes());
        page.extend_from_slice(&seq.to_le_bytes());
        page.extend_from_slice(&0u32.to_le_bytes()); // CRC placeholder
        page.push(lacing.len() as u8);
        page.extend_from_slice(&lacing);
        page.extend_from_slice(&body);

        let crc = ogg_crc32(&page);
        page[22..26].copy_from_slice(&crc.to_le_bytes());
        page
    }

    fn build_opus_head(channels: u8, pre_skip: u16) -> Vec<u8> {
        let mut head = Vec::with_capacity(19);
        head.extend_from_slice(b"OpusHead");
        head.push(1); // version
        head.push(channels);
        head.extend_from_slice(&pre_skip.to_le_bytes());
        head.extend_from_slice(&48_000u32.to_le_bytes()); // input sample rate
        head.extend_from_slice(&0i16.to_le_bytes()); // output gain
        head.push(0); // channel mapping family
        head
    }

    fn build_opus_tags() -> Vec<u8> {
        let mut tags = Vec::new();
        tags.extend_from_slice(b"OpusTags");
        tags.extend_from_slice(&4u32.to_le_bytes());
        tags.extend_from_slice(b"zaly");
        tags.extend_from_slice(&0u32.to_le_bytes());
        tags
    }

    #[test]
    fn decodes_wav_to_canonical_pcm16_wav() {
        // 0.25s @ 16 kHz mono = 4000 samples
        let samples: Vec<i16> = (0..4000)
            .map(|i| (((i as f32) * 0.1).sin() * 12_000.0) as i16)
            .collect();
        let wav = build_pcm16_wav(16_000, 1, &samples);

        let decoded = decode_voice_to_wav(&wav, Some("wav")).expect("wav decoded");
        assert_eq!(decoded.sample_rate, 16_000);
        assert_eq!(decoded.channels, 1);
        assert!((decoded.duration_secs - 0.25).abs() < 1e-6);
        assert_eq!(&decoded.wav_bytes[0..4], b"RIFF");
        assert_eq!(&decoded.wav_bytes[8..12], b"WAVE");
        assert_eq!(decoded.wav_bytes.len(), 44 + samples.len() * 2);
    }

    #[test]
    fn decodes_synthesized_ogg_opus_and_strips_pre_skip() {
        let mut enc = opus::Encoder::new(48_000, opus::Channels::Mono, opus::Application::Voip)
            .expect("opus encoder");
        let frame: Vec<i16> = (0..960)
            .map(|i| {
                ((2.0 * std::f32::consts::PI * 440.0 * i as f32 / 48_000.0).sin() * 8000.0) as i16
            })
            .collect();
        let mut pkt_buf = [0u8; 4000];
        let mut opus_packets = Vec::new();
        for _ in 0..5 {
            let n = enc.encode(&frame, &mut pkt_buf).expect("encode opus frame");
            opus_packets.push(pkt_buf[..n].to_vec());
        }

        let pre_skip: u16 = 312;
        let opus_head = build_opus_head(1, pre_skip);
        let opus_tags = build_opus_tags();

        let mut ogg = Vec::new();
        ogg.extend_from_slice(&build_ogg_page(1, 0, 0x02, 0, &[&opus_head]));
        ogg.extend_from_slice(&build_ogg_page(1, 1, 0x00, 0, &[&opus_tags]));
        let pkt_refs: Vec<&[u8]> = opus_packets.iter().map(Vec::as_slice).collect();
        ogg.extend_from_slice(&build_ogg_page(1, 2, 0x04, 5 * 960, &pkt_refs));

        let decoded = decode_voice_to_wav(&ogg, Some("ogg")).expect("ogg opus decoded");
        assert_eq!(decoded.sample_rate, 48_000);
        assert_eq!(decoded.channels, 1);
        let expected_samples = 5 * 960 - usize::from(pre_skip);
        assert_eq!(decoded.wav_bytes.len(), 44 + expected_samples * 2);
        assert!((decoded.duration_secs - (expected_samples as f64 / 48_000.0)).abs() < 1e-6);
    }

    #[test]
    fn rejects_empty_oversized_and_zero_sample_inputs() {
        assert!(decode_voice_to_wav(&[], Some("wav")).is_err());

        let too_big = vec![0u8; MAX_VOICE_INPUT_BYTES + 1];
        assert!(decode_voice_to_wav(&too_big, Some("wav")).is_err());

        let empty_wav = build_pcm_u8_wav(16_000, 1, &[]);
        assert!(decode_voice_to_wav(&empty_wav, Some("wav")).is_err());

        assert!(decode_voice_to_wav(b"not an audio container", Some("m4a")).is_err());

        // Unsupported > 2 channels in Symphonia path
        let quad_wav = build_pcm16_wav(16_000, 4, &[0i16; 16]);
        assert!(decode_voice_to_wav(&quad_wav, Some("wav")).is_err());
    }

    #[test]
    fn rejects_invalid_opus_head_and_audio_bomb_duration() {
        // Invalid OpusHead channel count (0 channels)
        let bad_head = build_opus_head(0, 0);
        let opus_tags = build_opus_tags();
        let mut bad_ogg = Vec::new();
        bad_ogg.extend_from_slice(&build_ogg_page(2, 0, 0x02, 0, &[&bad_head]));
        bad_ogg.extend_from_slice(&build_ogg_page(2, 1, 0x04, 0, &[&opus_tags]));
        assert!(decode_voice_to_wav(&bad_ogg, Some("ogg")).is_err());

        // Malformed OpusHead magic (19 bytes but wrong signature)
        let mut bad_magic = build_opus_head(1, 0);
        bad_magic[..8].copy_from_slice(b"NotOpusH");
        let mut bad_magic_ogg = Vec::new();
        bad_magic_ogg.extend_from_slice(&build_ogg_page(3, 0, 0x02, 0, &[&bad_magic]));
        bad_magic_ogg.extend_from_slice(&build_ogg_page(3, 1, 0x04, 0, &[&opus_tags]));
        assert!(decode_voice_to_wav(&bad_magic_ogg, Some("ogg")).is_err());

        // Audio bomb: 8 kHz mono 8-bit PCM for 601 seconds (~4.8 MB input < 10 MiB, > 600s cap)
        let bomb_samples = vec![128u8; 8_000 * 601];
        let bomb_wav = build_pcm_u8_wav(8_000, 1, &bomb_samples);
        assert!(bomb_wav.len() < MAX_VOICE_INPUT_BYTES);
        let err = decode_voice_to_wav(&bomb_wav, Some("wav")).expect_err("audio bomb must fail");
        assert!(
            err.to_string().contains("duration") || err.to_string().contains("limit"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn decodes_stereo_ogg_opus_with_pre_skip() {
        let mut enc = opus::Encoder::new(48_000, opus::Channels::Stereo, opus::Application::Audio)
            .expect("stereo opus encoder");
        // 960 frames * 2 channels = 1920 interleaved i16 samples per 20ms frame
        let frame: Vec<i16> = (0..960)
            .flat_map(|i| {
                let s = ((2.0 * std::f32::consts::PI * 330.0 * i as f32 / 48_000.0).sin() * 6000.0)
                    as i16;
                [s, -s]
            })
            .collect();
        let mut pkt_buf = [0u8; 4000];
        let mut opus_packets = Vec::new();
        for _ in 0..4 {
            let n = enc.encode(&frame, &mut pkt_buf).expect("encode stereo");
            opus_packets.push(pkt_buf[..n].to_vec());
        }

        let pre_skip: u16 = 120;
        let opus_head = build_opus_head(2, pre_skip);
        let opus_tags = build_opus_tags();
        let mut ogg = Vec::new();
        ogg.extend_from_slice(&build_ogg_page(4, 0, 0x02, 0, &[&opus_head]));
        ogg.extend_from_slice(&build_ogg_page(4, 1, 0x00, 0, &[&opus_tags]));
        let pkt_refs: Vec<&[u8]> = opus_packets.iter().map(Vec::as_slice).collect();
        ogg.extend_from_slice(&build_ogg_page(4, 2, 0x04, 4 * 960, &pkt_refs));

        let decoded = decode_voice_to_wav(&ogg, Some("ogg")).expect("stereo ogg opus decoded");
        assert_eq!(decoded.sample_rate, 48_000);
        assert_eq!(decoded.channels, 2);
        let expected_samples = (4 * 960 - usize::from(pre_skip)) * 2;
        assert_eq!(decoded.wav_bytes.len(), 44 + expected_samples * 2);
    }

    #[test]
    fn rejects_ogg_opus_with_excessive_empty_packets() {
        let opus_head = build_opus_head(1, 0);
        let opus_tags = build_opus_tags();
        let mut ogg = Vec::new();
        ogg.extend_from_slice(&build_ogg_page(9, 0, 0x02, 0, &[&opus_head]));
        ogg.extend_from_slice(&build_ogg_page(9, 1, 0x00, 0, &[&opus_tags]));
        let empty_pkt: &[u8] = &[];
        let batch = vec![empty_pkt; 200];
        for seq in 2..6 {
            ogg.extend_from_slice(&build_ogg_page(9, seq, 0x00, 0, &batch));
        }
        let err = decode_voice_to_wav(&ogg, Some("ogg")).unwrap_err();
        assert!(
            err.to_string().contains("empty") || err.to_string().contains("packet"),
            "unexpected error: {err}"
        );
    }
}
