//! Worker threads for active 1-on-1 calls (RTCP keepalive, P2P, Opus TX, RTP RX).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use zalo_domain::events::DomainEvent;
use zalo_protocol::call::relay::RelayClient;
use zalo_protocol::call::rtp::{PT_H264, PT_H264_PARAM, PT_HEVC, PT_HEVC_PARAM, PT_OPUS};
use zalo_protocol::call::transport::MediaTransport;

use crate::host::RtcHost;
use crate::one_to_one::assembler::H264Assembler;

pub(crate) struct RtcpThreadParams {
    pub relay: Arc<RelayClient>,
    pub transport: Arc<MediaTransport>,
    pub stop: Arc<AtomicBool>,
    pub cam_flag: Arc<AtomicBool>,
    pub vid_flag: Arc<AtomicBool>,
    pub peer_vid_flag: Arc<AtomicBool>,
    pub session: String,
}

pub(crate) fn spawn_rtcp_maintenance(params: RtcpThreadParams) {
    let RtcpThreadParams {
        relay,
        transport,
        stop,
        cam_flag,
        vid_flag,
        peer_vid_flag,
        session,
    } = params;
    let t0 = std::time::Instant::now();
    std::thread::spawn(move || {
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
            let is_vid = vid_flag.load(Ordering::Relaxed);
            if has_relay && !fwd_inited && ticks >= 2 {
                let _ = relay.send_req_forward_camera(cam_flag.load(Ordering::Relaxed), 0);
                fwd_inited = true;
            }
            if is_vid && !transport.has_rx_video() && matches!(ticks, 3 | 10 | 20 | 35 | 55) {
                transport.send_pli();
            }
            if ticks.is_multiple_of(2) {
                transport.send_twcc();
            }
            if is_vid && ticks.is_multiple_of(2) {
                transport.send_video_rtcp();
            }
            if is_vid
                && ticks.is_multiple_of(25)
                && peer_vid_flag.load(Ordering::Relaxed)
                && transport
                    .rx_video_idle_for()
                    .is_some_and(|idle| idle >= Duration::from_millis(2500))
            {
                transport.send_pli();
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
            if has_relay && ticks.is_multiple_of(60) {
                let _ = relay.send_stream_register(&session);
            }
        }
    });
}

pub(crate) fn spawn_p2p_keepalive(relay: Arc<RelayClient>, stop: Arc<AtomicBool>) {
    let t0 = std::time::Instant::now();
    std::thread::spawn(move || {
        let mut announced = false;
        let mut hello_delay = Duration::from_millis(100);
        let mut hellos_left = 6u32;
        let mut hello_at = std::time::Instant::now();
        while !stop.load(Ordering::Relaxed) {
            if hellos_left > 0 && hello_at.elapsed() >= hello_delay && relay.p2p_pending() {
                let _ = relay.send_p2p_hello_round();
                hellos_left -= 1;
                hello_delay = std::cmp::min(hello_delay * 2, Duration::from_millis(1600));
                hello_at = std::time::Instant::now();
            }
            if !announced && relay.p2p_peer().is_some() {
                let _ = relay.announce_p2p_media();
                announced = true;
            }
            let _ = relay.send_p2p_keepalive((t0.elapsed().as_millis() % 10_000) as u16);
            std::thread::sleep(Duration::from_millis(100));
        }
    });
}

pub(crate) fn spawn_opus_tx(
    transport: Arc<MediaTransport>,
    stop: Arc<AtomicBool>,
    sent: Arc<AtomicU64>,
    captured: Receiver<Vec<u8>>,
) {
    std::thread::spawn(move || {
        while !stop.load(Ordering::Relaxed) {
            if let Ok(pkt) = captured.recv_timeout(Duration::from_millis(200))
                && transport.send_audio(&pkt).is_ok()
            {
                sent.fetch_add(1, Ordering::Relaxed);
            }
        }
    });
}

pub(crate) type VideoOutSlot = Arc<Mutex<Option<SyncSender<(Vec<u8>, bool)>>>>;

pub(crate) struct RxThreadParams {
    pub host: Arc<dyn RtcHost>,
    pub call_id: u64,
    pub transport: Arc<MediaTransport>,
    pub relay: Arc<RelayClient>,
    pub stop: Arc<AtomicBool>,
    pub incoming: SyncSender<(u64, Vec<u8>)>,
    pub video_out: VideoOutSlot,
    pub vid_flag: Arc<AtomicBool>,
    pub recvd: Arc<AtomicU64>,
    pub peer_ended: Arc<AtomicBool>,
    pub peer_video_expected: Arc<AtomicBool>,
    pub reset_video_asm: Arc<AtomicBool>,
}

pub(crate) fn spawn_media_rx(params: RxThreadParams) {
    let RxThreadParams {
        host,
        call_id,
        transport,
        relay,
        stop,
        incoming,
        video_out,
        vid_flag,
        recvd,
        peer_ended,
        peer_video_expected,
        reset_video_asm,
    } = params;
    let mut asm = H264Assembler::default();
    std::thread::spawn(move || {
        while !stop.load(Ordering::Relaxed) {
            if relay.take_peer_ended() {
                peer_ended.store(true, Ordering::Relaxed);
                break;
            }
            if let Some(peer_cam) = relay.take_peer_camera_state() {
                peer_video_expected.store(peer_cam, Ordering::Relaxed);
                host.emit_event(DomainEvent::CallPeerCam {
                    call_id,
                    on: peer_cam,
                    screen_share: false,
                });
            }
            if relay.take_keyframe_request() {
                transport.send_pli();
            }
            if reset_video_asm.swap(false, Ordering::Relaxed) {
                asm.reset();
            }
            let Ok(Some((pkt, roc))) = transport.try_recv_packet_with_roc() else {
                for skipped in transport.take_video_skipped_seqs() {
                    asm.note_skipped_seq(skipped);
                }
                continue;
            };
            for skipped in transport.take_video_skipped_seqs() {
                asm.note_skipped_seq(skipped);
            }
            recvd.fetch_add(1, Ordering::Relaxed);
            match pkt.payload_type {
                PT_OPUS | 61 | 109 => {
                    let ext_seq = ((roc as u64) << 16) | (pkt.seq as u64);
                    let _ = incoming.try_send((ext_seq, pkt.payload));
                }
                PT_H264 | PT_H264_PARAM | PT_HEVC | PT_HEVC_PARAM => {
                    if !vid_flag.load(Ordering::Relaxed) {
                        continue;
                    }
                    let (frames, gap) = asm.push(pkt, roc);
                    if gap {
                        transport.send_pli();
                    }
                    let out_tx = video_out.lock().ok().and_then(|g| g.clone());
                    if let Some(tx) = out_tx {
                        for f in frames {
                            if tx.try_send((f.annexb, f.hevc)).is_err() {
                                transport.send_pli();
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    });
}
