//! Worker threads spawned by `GroupMediaRunner` (RTCP tick, video TX, audio TX, RX demux, stats).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use zalo_domain::config::ZaloCoreConfig;
use zalo_protocol::call::relay::RelayClient;
use zalo_protocol::call::rtp::{PT_H264, PT_H264_PARAM, PT_HEVC, PT_HEVC_PARAM, PT_OPUS};
use zalo_protocol::call::srtp::SrtpKey;
use zalo_protocol::call::transport::MediaTransport;

use crate::group::audio_crypto::{GroupAudioCrypto, subscriber_config_with, zaly_publish_layers};
use crate::group::sfu_media::{GroupVideoFrame, InboundVideoFrame, MediaEvent};
use crate::group::stats::GroupCallStats;
use crate::one_to_one::assembler::H264Assembler;

const GROUP_VIDEO_STATS: &[u8] = zaly_assets::rtc::GROUP_VIDEO_STATS;

pub(crate) struct SfuThreadsParams {
    pub stop: Arc<AtomicBool>,
    pub relay: Arc<RelayClient>,
    pub transport: Arc<MediaTransport>,
    pub muted: Arc<AtomicBool>,
    pub cam_on: Arc<AtomicBool>,
    pub dropped_video: Arc<AtomicBool>,
    pub members: Arc<Mutex<Vec<u32>>>,
    pub own_short: u32,
    pub call_id: u32,
    pub is_callee: bool,
    pub session: String,
    pub inbound_primary: String,
    pub inbound_fallback: Option<String>,
    pub data_dir: Option<PathBuf>,
    pub core_config: ZaloCoreConfig,
    pub stats: Arc<GroupCallStats>,
    pub video_in_rx: Receiver<(Vec<u8>, bool, Option<u64>)>,
    pub video_tx: mpsc::Sender<GroupVideoFrame>,
    pub event_tx: mpsc::UnboundedSender<MediaEvent>,
    pub captured: Receiver<Vec<u8>>,
    pub speaking_rx: Receiver<(u32, bool)>,
    pub level_rx: Option<Receiver<f32>>,
    pub incoming: SyncSender<(u32, u64, Vec<u8>)>,
}

pub(crate) fn spawn_sfu_threads(params: SfuThreadsParams) -> Vec<JoinHandle<()>> {
    let SfuThreadsParams {
        stop,
        relay,
        transport,
        muted,
        cam_on,
        dropped_video,
        members,
        own_short,
        call_id,
        is_callee,
        session,
        inbound_primary,
        inbound_fallback,
        data_dir,
        core_config,
        stats,
        video_in_rx,
        video_tx,
        event_tx,
        captured,
        speaking_rx,
        level_rx,
        incoming,
    } = params;

    let mut threads = Vec::new();

    // ZRTC + RTCP maintenance tick (100 ms).
    {
        let relay = relay.clone();
        let transport = transport.clone();
        let stop = stop.clone();
        let muted_flag = muted.clone();
        let cam_flag = cam_on.clone();
        let is_host = !is_callee;
        let members = members.clone();
        let stats_tick = stats.clone();
        let cfg_tick = core_config;
        let t0 = Instant::now();
        threads.push(std::thread::spawn(move || {
            let mut ticks: u64 = 0;
            let mut fwd_seq: u32 = 1;
            let mut fwd_inited = false;
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(100));
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                ticks += 1;
                let has_relay = relay.stream_id() != Some([0, 0, 0, 0]);
                if has_relay && !fwd_inited && ticks >= 2 {
                    let c_on = cam_flag.load(Ordering::Relaxed);
                    let _ = relay.send_req_forward_camera(c_on, if c_on { 0 } else { 9 });
                    fwd_inited = true;
                }
                if ticks.is_multiple_of(15) {
                    transport.send_twcc();
                }
                if ticks.is_multiple_of(2) {
                    transport.send_video_rtcp();
                }
                if ticks.is_multiple_of(10) {
                    if has_relay {
                        let rx_sec = transport.take_rx_audio_second();
                        let _ = relay.send_req_forward_status(fwd_seq, rx_sec);
                        fwd_seq = fwd_seq.wrapping_add(1);
                    }
                    transport.send_rtcp_reports();
                }
                if has_relay && ticks.is_multiple_of(20) {
                    let _ = relay.send_keepalive(t0.elapsed().as_millis() as u32);
                }
                if has_relay && ticks.is_multiple_of(10) {
                    let _ = relay.send_group_quality_config(zaly_publish_layers(is_callee));
                    let _ = stats_tick.quality_log_n.fetch_add(1, Ordering::Relaxed);
                    if let Some((include_self, peer_mask)) =
                        subscriber_config_with(&cfg_tick, is_callee)
                    {
                        let roster = members.lock().map(|g| g.clone()).unwrap_or_default();
                        let _ = relay.send_group_subscribers(
                            own_short,
                            &roster,
                            include_self,
                            peer_mask,
                        );
                        let _ = stats_tick.subscriber_log_n.fetch_add(1, Ordering::Relaxed);
                    }
                }
                if has_relay && ticks.is_multiple_of(5) && cam_flag.load(Ordering::Relaxed) {
                    let _ = transport
                        .send_video_stats(t0.elapsed().as_micros() as u64, GROUP_VIDEO_STATS);
                }
                if has_relay && !session.is_empty() && ticks.is_multiple_of(60) {
                    let unmuted = !muted_flag.load(Ordering::Relaxed);
                    let cam_now = cam_flag.load(Ordering::Relaxed);
                    let _ = relay
                        .send_group_zavi_ping(call_id, is_host, &session, true, unmuted, cam_now);
                }
            }
        }));
    }

    // Video TX thread.
    {
        let transport = transport.clone();
        let stop = stop.clone();
        let dropped = dropped_video;
        let event_tx = event_tx.clone();
        let stats_vtx = stats.clone();
        threads.push(std::thread::spawn(move || {
            let mut errors = 0u32;
            let mut key_sent = false;
            while !stop.load(Ordering::Relaxed) {
                match video_in_rx.recv_timeout(Duration::from_millis(250)) {
                    Ok((annexb, key, ts_us)) => {
                        let need_key = !key_sent || dropped.load(Ordering::Relaxed);
                        if !key && need_key {
                            let _ = event_tx.send(MediaEvent::RequestKeyframe);
                            continue;
                        }
                        match transport.send_video_annexb_at_us(&annexb, key, ts_us) {
                            Ok(()) => {
                                stats_vtx.tx_video.fetch_add(1, Ordering::Relaxed);
                                if key {
                                    stats_vtx.tx_key.fetch_add(1, Ordering::Relaxed);
                                    key_sent = true;
                                    dropped.store(false, Ordering::Relaxed);
                                }
                            }
                            Err(e) => {
                                if errors < 5 {
                                    eprintln!("group video send failed: {e}");
                                }
                                errors = errors.saturating_add(1);
                            }
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        }));
    }

    // Inbound video forwarder.
    let (dec_tx, dec_rx) = std::sync::mpsc::sync_channel::<InboundVideoFrame>(48);
    {
        let stop_fwd = stop.clone();
        threads.push(std::thread::spawn(move || {
            while !stop_fwd.load(Ordering::Relaxed) {
                match dec_rx.recv_timeout(Duration::from_millis(250)) {
                    Ok(frame) => {
                        let _ = video_tx.try_send(GroupVideoFrame::Compressed(frame));
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        }));
    }

    // Audio TX thread.
    {
        let transport = transport.clone();
        let stop = stop.clone();
        let stats_atx = stats.clone();
        threads.push(std::thread::spawn(move || {
            let mut errors = 0u32;
            let mut was_muted = false;
            let mut silence_enc = zalo_media::audio::OpusEncoder::new().ok();
            let silence_pcm = [0i16; zalo_media::audio::FRAME_SAMPLES];
            while !stop.load(Ordering::Relaxed) {
                match captured.recv_timeout(Duration::from_millis(45)) {
                    Ok(mut pkt) => {
                        let is_muted = muted.load(Ordering::Relaxed);
                        if is_muted && !was_muted {
                            while captured.try_recv().is_ok() {}
                            if let Some(enc) = silence_enc.as_mut()
                                && let Ok(sil) = enc.encode(&silence_pcm)
                            {
                                pkt = sil;
                            }
                        }
                        was_muted = is_muted;
                        if let Err(e) = transport.send_audio(&pkt) {
                            if errors < 5 {
                                eprintln!("group audio send failed: {e}");
                            }
                            errors = errors.saturating_add(1);
                        } else {
                            stats_atx.tx_audio.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        if let Some(enc) = silence_enc.as_mut()
                            && let Ok(sil) = enc.encode(&silence_pcm)
                            && transport.send_audio(&sil).is_ok()
                        {
                            stats_atx.tx_audio.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        }));
    }

    // Group relay RX thread.
    {
        let relay_in = relay.clone();
        let transport = transport;
        let stop = stop.clone();
        let event_tx_rx = event_tx.clone();
        let cfg_dir_dump = data_dir.clone();
        let stats_rx = stats.clone();
        let members_rx = members.clone();
        let audio_key_primary = SrtpKey::from_session_blob(&inbound_primary).ok();
        let audio_key_fallback = inbound_fallback
            .as_deref()
            .and_then(|k| SrtpKey::from_session_blob(k).ok());
        threads.push(std::thread::spawn(move || {
            let mut errors = 0u32;
            let mut audio_crypto = GroupAudioCrypto::new(audio_key_primary, audio_key_fallback);
            let mut audio_log_n: u32 = 0;
            let mut h264_map: HashMap<u32, (H264Assembler, Instant)> = HashMap::new();
            let mut last_pli: HashMap<u32, Instant> = HashMap::new();
            let mut wait_key: HashMap<u32, bool> = HashMap::new();
            while !stop.load(Ordering::Relaxed) {
                if relay_in.take_peer_ended() {
                    let _ = event_tx_rx.send(MediaEvent::PeerEnded);
                    break;
                }
                let recv = transport.try_recv_packet_with_roc();
                if relay_in.take_keyframe_request() {
                    stats_rx.rx_pli.fetch_add(1, Ordering::Relaxed);
                    let _ = event_tx_rx.send(MediaEvent::RequestKeyframe);
                }
                match recv {
                    Ok(Some((pkt, roc))) => {
                        stats_rx.rx_total.fetch_add(1, Ordering::Relaxed);
                        if let Some(&b0) = pkt.payload.first() {
                            stats_rx.record_first_byte(b0);
                        }
                        let roster_ok = pkt.ssrc != 0
                            && pkt.ssrc != own_short
                            && members_rx
                                .lock()
                                .map(|g| g.contains(&pkt.ssrc))
                                .unwrap_or(false);
                        match pkt.payload_type {
                            PT_OPUS | 61 | 109 => {
                                if !roster_ok {
                                    continue;
                                }
                                stats_rx.rx_audio.fetch_add(1, Ordering::Relaxed);
                                let ext = ((roc as u64) << 16) | pkt.seq as u64;
                                stats_rx.record_ssrc(pkt.ssrc);
                                let raw_head: String = pkt
                                    .payload
                                    .iter()
                                    .take(6)
                                    .map(|b| format!("{b:02x}"))
                                    .collect();
                                let (opus_payload, mode_label) = audio_crypto.resolve(
                                    pkt.ssrc,
                                    pkt.payload_type,
                                    roc,
                                    pkt.payload,
                                );
                                if opus_payload.is_empty() {
                                    continue;
                                }
                                if audio_log_n < 5 {
                                    let out_head: String = opus_payload
                                        .iter()
                                        .take(6)
                                        .map(|b| format!("{b:02x}"))
                                        .collect();
                                    let line = format!(
                                        "audio#{} pt={} ssrc={} seq={} len={} mode={} raw={} out={}",
                                        audio_log_n,
                                        pkt.payload_type,
                                        pkt.ssrc,
                                        pkt.seq,
                                        opus_payload.len(),
                                        mode_label,
                                        raw_head,
                                        out_head
                                    );
                                    let safe = crate::config::sanitize_log_text(&line);
                                    eprintln!("[gmedia] {safe}");
                                    if let Some(dir) = &cfg_dir_dump {
                                        crate::config::append_rotated_log(
                                            dir,
                                            "group.log",
                                            &format!("[gmedia] {safe}\n"),
                                        );
                                    }
                                    audio_log_n += 1;
                                }
                                let _ = incoming.try_send((pkt.ssrc, ext, opus_payload));
                            }
                            PT_H264 | PT_H264_PARAM | PT_HEVC | PT_HEVC_PARAM => {
                                if !roster_ok {
                                    continue;
                                }
                                stats_rx.rx_video.fetch_add(1, Ordering::Relaxed);
                                stats_rx.record_ssrc(pkt.ssrc);
                                let n = stats_rx.pkt_n.fetch_add(1, Ordering::Relaxed);
                                if n < 5 {
                                    let head: String = pkt
                                        .payload
                                        .iter()
                                        .take(8)
                                        .map(|b| format!("{b:02x}"))
                                        .collect();
                                    eprintln!(
                                        "[gmedia] video#{} pt={} len={} seq={} ts={} m={} head={head}",
                                        n,
                                        pkt.payload_type,
                                        pkt.payload.len(),
                                        pkt.seq,
                                        pkt.timestamp,
                                        pkt.marker
                                    );
                                }
                                let ssrc = pkt.ssrc;
                                if !h264_map.contains_key(&ssrc) && h264_map.len() >= 8 {
                                    let roster = members_rx
                                        .lock()
                                        .map(|g| g.clone())
                                        .unwrap_or_default();
                                    let evict_target = h264_map
                                        .keys()
                                        .find(|s| !roster.contains(s))
                                        .copied()
                                        .or_else(|| {
                                            h264_map
                                                .iter()
                                                .filter(|(_, (_, ts))| {
                                                    ts.elapsed() >= Duration::from_secs(5)
                                                })
                                                .min_by_key(|(_, (_, ts))| *ts)
                                                .map(|(&s, _)| s)
                                        });
                                    if let Some(evict) = evict_target {
                                        h264_map.remove(&evict);
                                        last_pli.remove(&evict);
                                        wait_key.remove(&evict);
                                    } else {
                                        continue;
                                    }
                                }
                                let now = Instant::now();
                                let (asm, last_seen) = h264_map
                                    .entry(ssrc)
                                    .or_insert_with(|| (H264Assembler::default(), now));
                                *last_seen = now;
                                let (frames, gap, frame_lost) = asm.push_with_loss(pkt, roc);
                                if frame_lost {
                                    wait_key.insert(ssrc, true);
                                }
                                if gap || frame_lost {
                                    let should_pli = last_pli
                                        .get(&ssrc)
                                        .map(|t| t.elapsed() >= Duration::from_millis(1500))
                                        .unwrap_or(true);
                                    if should_pli {
                                        transport.send_pli();
                                        last_pli.insert(ssrc, Instant::now());
                                    }
                                }
                                for f in frames {
                                    if f.key {
                                        wait_key.insert(ssrc, false);
                                    } else if *wait_key.get(&ssrc).unwrap_or(&false) {
                                        continue;
                                    }
                                    let frame = InboundVideoFrame {
                                        annexb: f.annexb,
                                        key: f.key,
                                        hevc: f.hevc,
                                        ssrc,
                                    };
                                    if dec_tx.try_send(frame).is_err() {
                                        wait_key.insert(ssrc, true);
                                        let should_pli = last_pli
                                            .get(&ssrc)
                                            .map(|t| t.elapsed() >= Duration::from_millis(1500))
                                            .unwrap_or(true);
                                        if should_pli {
                                            transport.send_pli();
                                            last_pli.insert(ssrc, Instant::now());
                                        }
                                    } else {
                                        stats_rx.frames_pushed.fetch_add(1, Ordering::Relaxed);
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    Ok(None) => {}
                    Err(e) => {
                        if errors < 5 {
                            eprintln!("group audio receive failed: {e}");
                        }
                        errors = errors.saturating_add(1);
                    }
                }
            }
        }));
    }

    // Periodic stats logger (every 5s).
    {
        let stop = stop.clone();
        let relay_stats = relay;
        let started = Instant::now();
        let log_dir = data_dir;
        let stats_log = stats;
        threads.push(std::thread::spawn(move || {
            let mut last = (0u64, 0u64, 0u64, 0u64);
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(5000));
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let cur = stats_log.counts_snapshot();
                let secs = started.elapsed().as_secs();
                if cur == last {
                    continue;
                }
                let line = stats_log.format_summary(secs, relay_stats.peer_rx_packets());
                last = cur;
                let safe = crate::config::sanitize_log_text(&line);
                eprintln!("[gmedia] {safe}");
                if let Some(dir) = &log_dir {
                    crate::config::append_rotated_log(
                        dir,
                        "group.log",
                        &format!("[gmedia] {safe}\n"),
                    );
                }
            }
        }));
    }

    // Active speaker forwarder.
    {
        let stop = stop.clone();
        let event_tx = event_tx.clone();
        threads.push(std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                match speaking_rx.recv_timeout(Duration::from_millis(120)) {
                    Ok((ssrc, on)) => {
                        let _ = event_tx.send(MediaEvent::GroupSpeaking { ssrc, on });
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        }));
    }

    // Mic level forwarder.
    if let Some(level_rx) = level_rx {
        threads.push(std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                match level_rx.recv_timeout(Duration::from_millis(200)) {
                    Ok(lvl) => {
                        let _ = event_tx.send(MediaEvent::MicLevel(lvl));
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        }));
    }

    threads
}
