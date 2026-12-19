//! Group SFU relay handshake, subscriber configuration, and per-SSRC Opus decryption auto-detect.

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::time::Duration;

use zalo_domain::config::ZaloCoreConfig;
use zalo_protocol::call::relay::RelayClient;
use zalo_protocol::call::srtp::SrtpKey;

use crate::config;

pub(crate) fn subscriber_config_with(cfg: &ZaloCoreConfig, is_callee: bool) -> Option<(bool, u8)> {
    let raw = config::group_subscribe_override(cfg);
    match raw.as_deref().map(str::trim) {
        Some("off" | "0" | "false") => None,
        Some("host" | "peers") => Some((false, 0x06)),
        Some("full") => Some((true, 0xff)),
        _ => {
            if is_callee {
                Some((true, 0x03))
            } else {
                Some((false, 0x06))
            }
        }
    }
}

/// Configure the `0x0c` video publish layer (`VidQualConfig`, bitrate in **kbps**).
/// Advertise only 1 layer matching the actual encoder output dimensions (640x480 @ 700 kbps)
/// so the SFU does not request a higher layer that stalls the peer.
pub(crate) fn zaly_publish_layers(_is_callee: bool) -> &'static [(u8, u32, u16, u16)] {
    &[(0, 700, 640, 480)]
}

pub(crate) fn group_member_uids(peers: &[u32], own: u32) -> Vec<u32> {
    let mut out: Vec<u32> = peers.iter().copied().filter(|&u| u != 0).collect();
    if own != 0 {
        out.push(own);
    }
    out.sort_unstable();
    out.dedup();
    out
}

pub(crate) fn handshake_group_relay(
    relay: &mut RelayClient,
    relays: &[SocketAddr],
    session: &str,
    call_id: u32,
    own_short: u32,
    host_short: u32,
    video: bool,
) -> Result<(), String> {
    let host = if host_short != 0 {
        host_short
    } else {
        own_short
    };
    let is_callee = host != own_short;
    let is_host = !is_callee;
    if session.trim().is_empty() {
        return Err("group relay handshake: missing UDP session token".into());
    }
    let sess = session;
    let magic: [u8; 2] = if is_host { [0x01, 0x7e] } else { [0x01, 0x01] };
    let zavi_primary = zalo_protocol::call::zrtc::build_group_init_packet_magic_video(
        own_short, call_id, sess, true, true, magic, video,
    );
    let zavi_alt = zalo_protocol::call::zrtc::build_group_init_packet_magic_video(
        own_short,
        call_id,
        sess,
        true,
        true,
        [0x01, 0x01],
        video,
    );
    let fallback_1v1 = zalo_protocol::call::zrtc::build_init_packet_with(
        own_short,
        call_id,
        host,
        sess,
        if video || is_callee { 2 } else { 1 },
        if is_callee { 0x0c } else { 0x0b },
    );
    let primary_pkts = vec![zavi_primary.clone()];
    if relay
        .handshake_raw_packets(
            &relays[..1],
            &primary_pkts,
            call_id,
            Duration::from_millis(1800),
        )
        .is_ok()
    {
        return Ok(());
    }
    let all_pkts = vec![zavi_primary, zavi_alt, fallback_1v1];
    let mut res = relay.handshake_raw_packets(
        &relays[..1],
        &all_pkts,
        call_id,
        Duration::from_millis(2200),
    );
    if res.is_err() && relays.len() > 1 {
        res = relay.handshake_raw_packets(relays, &all_pkts, call_id, Duration::from_secs(3));
    }
    res.map(|_| ())
        .map_err(|e| format!("group relay handshake: {e}"))
}

/// Quick check of the RFC 6716 Opus TOC byte for Zalo VoIP mono speech (16 kHz / 20 ms).
pub(crate) fn is_plausible_voip_opus(payload: &[u8]) -> bool {
    let Some(&b0) = payload.first() else {
        return false;
    };
    let code = b0 & 0x03;
    let stereo = (b0 & 0x04) != 0;
    let config = b0 >> 3;
    !stereo && code == 0 && matches!(config, 1 | 5 | 9 | 13 | 15 | 18 | 22 | 26 | 30)
}

fn is_zalo_wb_opus(payload: &[u8]) -> bool {
    payload.first().copied() == Some(0x48)
}

fn decrypt_audio_noseq(
    key: &SrtpKey,
    pt: u8,
    ssrc: u32,
    roc: u32,
    payload: &[u8],
) -> Option<Vec<u8>> {
    let mut raw = Vec::with_capacity(12 + payload.len());
    raw.extend_from_slice(&[0x80, pt & 0x7f, 0, 0, 0, 0, 0, 0]);
    raw.extend_from_slice(&ssrc.to_be_bytes());
    raw.extend_from_slice(payload);
    let dec = key.unprotect_noseq(&raw, roc).ok()?;
    (dec.len() >= 12).then(|| dec[12..].to_vec())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AudioPeerMode {
    Detecting {
        plain_hits: u8,
        primary_hits: u8,
        fallback_hits: u8,
        seen: u8,
    },
    Plain,
    NoSeqPrimary,
    NoSeqFallback,
}

pub(crate) const MAX_AUDIO_CRYPTO_PEERS: usize = 64;

/// Per-SSRC `audSrtpNoSeq = 1` group audio decryption selector.
///
/// Disallows heuristic downgrade to [`AudioPeerMode::Plain`] whenever any SRTP key
/// (`primary` or `fallback`) is configured (`F-6f9c89587b`) and bounds tracked SSRCs
/// to [`MAX_AUDIO_CRYPTO_PEERS`] (`F-78089a2f98`).
pub(crate) struct GroupAudioCrypto {
    primary: Option<SrtpKey>,
    fallback: Option<SrtpKey>,
    pub(crate) modes: HashMap<u32, AudioPeerMode>,
    mode_lru: VecDeque<u32>,
}

impl GroupAudioCrypto {
    pub(crate) fn new(primary: Option<SrtpKey>, fallback: Option<SrtpKey>) -> Self {
        Self {
            primary,
            fallback,
            modes: HashMap::new(),
            mode_lru: VecDeque::with_capacity(MAX_AUDIO_CRYPTO_PEERS),
        }
    }

    pub(crate) fn resolve(
        &mut self,
        ssrc: u32,
        pt: u8,
        roc: u32,
        payload: Vec<u8>,
    ) -> (Vec<u8>, &'static str) {
        let has_keys = self.primary.is_some() || self.fallback.is_some();
        if !self.modes.contains_key(&ssrc) {
            if self.modes.len() >= MAX_AUDIO_CRYPTO_PEERS
                && let Some(evicted) = self.mode_lru.pop_front()
            {
                self.modes.remove(&evicted);
            }
            self.mode_lru.push_back(ssrc);
            let initial = if has_keys {
                AudioPeerMode::Detecting {
                    plain_hits: 0,
                    primary_hits: 0,
                    fallback_hits: 0,
                    seen: 0,
                }
            } else {
                AudioPeerMode::Plain
            };
            self.modes.insert(ssrc, initial);
        } else if let Some(pos) = self.mode_lru.iter().position(|&s| s == ssrc) {
            self.mode_lru.remove(pos);
            self.mode_lru.push_back(ssrc);
        }

        let Some(mode) = self.modes.get_mut(&ssrc) else {
            return (Vec::new(), "drop_unauth");
        };

        if !has_keys {
            *mode = AudioPeerMode::Plain;
            return (payload, "plain");
        }

        match *mode {
            AudioPeerMode::Plain => (Vec::new(), "drop_unauth"),
            AudioPeerMode::NoSeqPrimary => {
                if let Some(ref k) = self.primary
                    && let Some(dec) = decrypt_audio_noseq(k, pt, ssrc, roc, &payload)
                {
                    return (dec, "noseq_primary");
                }
                (Vec::new(), "drop_unauth")
            }
            AudioPeerMode::NoSeqFallback => {
                if let Some(ref k) = self.fallback
                    && let Some(dec) = decrypt_audio_noseq(k, pt, ssrc, roc, &payload)
                {
                    return (dec, "noseq_fallback");
                }
                (Vec::new(), "drop_unauth")
            }
            AudioPeerMode::Detecting {
                plain_hits: _,
                mut primary_hits,
                mut fallback_hits,
                mut seen,
            } => {
                let dec_primary = self
                    .primary
                    .as_ref()
                    .and_then(|k| decrypt_audio_noseq(k, pt, ssrc, roc, &payload));
                let primary_ok = dec_primary
                    .as_deref()
                    .map(is_plausible_voip_opus)
                    .unwrap_or(false);
                let primary_wb = dec_primary.as_deref().map(is_zalo_wb_opus).unwrap_or(false);
                let dec_fallback = self
                    .fallback
                    .as_ref()
                    .and_then(|k| decrypt_audio_noseq(k, pt, ssrc, roc, &payload));
                let fallback_ok = dec_fallback
                    .as_deref()
                    .map(is_plausible_voip_opus)
                    .unwrap_or(false);
                let fallback_wb = dec_fallback
                    .as_deref()
                    .map(is_zalo_wb_opus)
                    .unwrap_or(false);

                seen = seen.saturating_add(1);
                if primary_ok && (!fallback_ok || primary_wb || !fallback_wb) {
                    primary_hits = primary_hits.saturating_add(1);
                } else if fallback_ok {
                    fallback_hits = fallback_hits.saturating_add(1);
                }

                let (out, label) =
                    if primary_ok && primary_hits >= fallback_hits && primary_hits > 0 {
                        (dec_primary.unwrap_or_default(), "detect_noseq_primary")
                    } else if fallback_ok && fallback_hits > 0 {
                        (dec_fallback.unwrap_or_default(), "detect_noseq_fallback")
                    } else {
                        (Vec::new(), "detect_drop")
                    };

                if primary_hits >= 2 {
                    *mode = AudioPeerMode::NoSeqPrimary;
                    eprintln!("[gmedia] audio mode locked ssrc={ssrc} mode=noseq_primary");
                } else if fallback_hits >= 2 {
                    *mode = AudioPeerMode::NoSeqFallback;
                    eprintln!("[gmedia] audio mode locked ssrc={ssrc} mode=noseq_fallback");
                } else if seen >= 6 {
                    *mode = if primary_hits >= fallback_hits && self.primary.is_some() {
                        AudioPeerMode::NoSeqPrimary
                    } else if self.fallback.is_some() {
                        AudioPeerMode::NoSeqFallback
                    } else {
                        AudioPeerMode::NoSeqPrimary
                    };
                } else {
                    *mode = AudioPeerMode::Detecting {
                        plain_hits: 0,
                        primary_hits,
                        fallback_hits,
                        seen,
                    };
                }
                (out, label)
            }
        }
    }
}
