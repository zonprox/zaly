//! Group call SFU media runner: multi-SSRC audio + video RTP/SRTP transport.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use tokio::sync::mpsc;
use zalo_domain::config::ZaloCoreConfig;
use zalo_domain::model::call::VideoEffectsConfig;
use zalo_media::audio::GroupAudioEngine;
use zalo_protocol::voip::relay::RelayClient;
use zalo_protocol::voip::srtp::SESSION_KEY_LEN;
use zalo_protocol::voip::transport::MediaTransport;

use crate::devices;
use crate::group::audio_crypto::{
    group_member_uids, handshake_group_relay, subscriber_config_with, zaly_publish_layers,
};
use crate::group::sfu_threads::{SfuThreadsParams, spawn_sfu_threads};
use crate::group::stats::GroupCallStats;

#[derive(Debug, Clone)]
pub struct InboundVideoFrame {
    pub annexb: Vec<u8>,
    pub key: bool,
    pub hevc: bool,
    pub ssrc: u32,
}

pub enum GroupVideoFrame {
    Compressed(InboundVideoFrame),
}

#[derive(Debug, Clone)]
pub enum MediaEvent {
    PeerEnded,
    RequestKeyframe,
    PeerCamera(bool),
    GroupSpeaking { ssrc: u32, on: bool },
    MicLevel(f32),
}

fn preferred_audio(data_dir: Option<&std::path::Path>) -> (String, String) {
    match data_dir {
        Some(dir) => devices::preferred_audio_devices(dir),
        None => devices::system_default_audio_devices(),
    }
}

#[derive(Debug, Clone)]
pub struct GroupMediaConfig {
    pub relays: Vec<SocketAddr>,
    pub rtcp_relays: Vec<SocketAddr>,
    pub session: String,
    pub srtp_key: String,
    pub call_id: u32,
    pub own_short: u32,
    pub host_short: u32,
    pub video: bool,
    pub peers: Vec<u32>,
    pub data_dir: Option<std::path::PathBuf>,
    pub core_config: ZaloCoreConfig,
    pub noise_suppression: bool,
    pub video_effects: Arc<Mutex<VideoEffectsConfig>>,
}

/// Multi-SSRC ZRTC media runner for group calls.
pub struct GroupMediaRunner {
    stop: Arc<AtomicBool>,
    muted: Arc<AtomicBool>,
    cam_on: Arc<AtomicBool>,
    relay: Arc<RelayClient>,
    transport: Arc<MediaTransport>,
    video_out: std::sync::mpsc::SyncSender<(Vec<u8>, bool, Option<u64>)>,
    audio: Arc<Mutex<Option<GroupAudioEngine>>>,
    video_effects: Arc<Mutex<VideoEffectsConfig>>,
    members: Arc<Mutex<Vec<u32>>>,
    own_uid: u32,
    is_callee: bool,
    core_config: ZaloCoreConfig,
    threads: Vec<JoinHandle<()>>,
}

impl GroupMediaRunner {
    pub fn start(
        cfg: GroupMediaConfig,
        video_tx: mpsc::Sender<GroupVideoFrame>,
        event_tx: mpsc::UnboundedSender<MediaEvent>,
        stats: Arc<GroupCallStats>,
    ) -> Result<Self, String> {
        stats.reset();
        let valid_relays: Vec<SocketAddr> = cfg
            .relays
            .into_iter()
            .filter(crate::config::is_valid_relay_addr)
            .collect();
        if valid_relays.is_empty() {
            return Err("missing valid group call relay".into());
        }
        let valid_rtcp_relays: Vec<SocketAddr> = cfg
            .rtcp_relays
            .into_iter()
            .filter(crate::config::is_valid_relay_addr)
            .collect();
        if cfg.session.trim().is_empty()
            || (cfg.session.len() < SESSION_KEY_LEN && cfg.srtp_key.len() < SESSION_KEY_LEN)
        {
            return Err("group session/srtpKey missing or too short".into());
        }
        if cfg.own_short == 0 {
            return Err("missing own short UID for group room".into());
        }

        let mut relay = RelayClient::bind().map_err(|e| format!("UDP group relay: {e}"))?;
        let is_callee = cfg.host_short != 0 && cfg.host_short != cfg.own_short;
        let subscriber_cfg = subscriber_config_with(&cfg.core_config, is_callee);
        relay.set_p2p_side(if is_callee { 1 } else { 0 });
        handshake_group_relay(
            &mut relay,
            &valid_relays,
            &cfg.session,
            cfg.call_id,
            cfg.own_short,
            cfg.host_short,
            cfg.video,
        )?;
        relay.set_own_ssrc(cfg.own_short);
        if is_callee {
            relay.set_register_ssrc(cfg.own_short);
        }
        let ssrc_relay = {
            let r = relay.register_ssrc();
            if r != 0 { r } else { cfg.own_short }
        };
        let media_addr = relay.server().unwrap_or(valid_relays[0]);
        let relay = Arc::new(relay);
        if !cfg.session.is_empty() && relay.stream_id() != Some([0, 0, 0, 0]) {
            let _ = relay.send_group_zavi_ping(
                cfg.call_id,
                !is_callee,
                &cfg.session,
                true,
                true,
                cfg.video,
            );
            let _ = relay.send_group_quality_config(zaly_publish_layers(is_callee));
            let _ = relay.send_group_reference_clock(cfg.own_short, cfg.call_id, 0);
            let _ = relay.send_group_multi_sync(cfg.own_short, cfg.call_id, 0);
            if let Some((include_self, peer_mask)) = subscriber_cfg {
                let _ = relay.send_group_subscribers(
                    cfg.own_short,
                    &cfg.peers,
                    include_self,
                    peer_mask,
                );
            }
        }

        // WIRE-PROTOCOL / SECURITY (`F-897b88f9f9`): when a dedicated TLS-signaled `srtp_key`
        // (distinct from UDP-exposed `cfg.session`) is provided, NEVER fall back to `cfg.session`
        // as `inbound_fallback`. Only use `cfg.session` when `srtp_key` is absent (legacy interop).
        let (outbound_key, inbound_primary, inbound_fallback): (&str, &str, Option<&str>) =
            if cfg.srtp_key.len() >= SESSION_KEY_LEN && cfg.srtp_key != cfg.session {
                (&cfg.srtp_key, &cfg.srtp_key, None)
            } else {
                (&cfg.session, &cfg.session, None)
            };

        let transport = Arc::new(
            MediaTransport::new(
                relay.clone(),
                media_addr,
                outbound_key,
                cfg.own_short,
                ssrc_relay,
            )
            .map_err(|e| format!("group media transport: {e}"))?,
        );
        // WIRE-PROTOCOL CONSTRAINT (`F-c73c4c85cb`): Zavi SFU group calls use `audSrtpNoSeq = 1`
        // / `plain_media` audio and tagless `srtpNoSeq` video (no per-packet seq in IV or HMAC
        // tag); mitigated via relay/RTCP IP validation, strict roster SSRC filtering, and
        // `GroupAudioCrypto` plaintext-downgrade blocking when SRTP keys are configured.
        transport.enable_plain_media();
        transport.enable_audio_noseq();
        transport.enable_video_noseq();
        transport.enable_group_video_ext();
        if let Some(rtcp) = valid_rtcp_relays.first() {
            transport.set_rtcp_addr(*rtcp);
        }
        let initial_members = group_member_uids(&cfg.peers, cfg.own_short);
        transport.set_allowed_ssrcs(initial_members.iter().copied());
        transport
            .enable_multi_ssrc_remote(inbound_primary, inbound_fallback)
            .map_err(|e| format!("group SRTP inbound key: {e}"))?;

        let (mic_dev, speaker_dev) = preferred_audio(cfg.data_dir.as_deref());
        let mut audio = match GroupAudioEngine::start_with_noise_suppression(
            cfg.own_short,
            &mic_dev,
            &speaker_dev,
            cfg.noise_suppression,
        ) {
            Ok(a) => a,
            Err(_) if mic_dev != "default" || speaker_dev != "default" => {
                GroupAudioEngine::start_with_noise_suppression(
                    cfg.own_short,
                    "default",
                    "default",
                    cfg.noise_suppression,
                )
                .map_err(|e| format!("group audio engine: {e}"))?
            }
            Err(e) => return Err(format!("group audio engine: {e}")),
        };
        let captured = audio
            .take_captured()
            .ok_or_else(|| "failed to open group microphone channel".to_string())?;
        let speaking_rx = audio
            .take_speaking()
            .ok_or_else(|| "failed to open group active-speaker channel".to_string())?;
        let level_rx = audio.take_level();
        let incoming = audio.incoming.clone();
        let muted = audio.muted_flag();
        let cam_on = Arc::new(AtomicBool::new(cfg.video));
        let dropped_video = Arc::new(AtomicBool::new(false));
        let (video_out, video_in_rx) =
            std::sync::mpsc::sync_channel::<(Vec<u8>, bool, Option<u64>)>(8);
        let audio = Arc::new(Mutex::new(Some(audio)));
        let members = Arc::new(Mutex::new(group_member_uids(&cfg.peers, cfg.own_short)));
        let stop = Arc::new(AtomicBool::new(false));

        let inbound_primary_s = inbound_primary.to_string();
        let inbound_fallback_s = inbound_fallback.map(str::to_string);

        let threads = spawn_sfu_threads(SfuThreadsParams {
            stop: stop.clone(),
            relay: relay.clone(),
            transport: transport.clone(),
            muted: muted.clone(),
            cam_on: cam_on.clone(),
            dropped_video: dropped_video.clone(),
            members: members.clone(),
            own_short: cfg.own_short,
            call_id: cfg.call_id,
            is_callee,
            session: cfg.session,
            inbound_primary: inbound_primary_s,
            inbound_fallback: inbound_fallback_s,
            data_dir: cfg.data_dir,
            core_config: cfg.core_config.clone(),
            stats: stats.clone(),
            video_in_rx,
            video_tx,
            event_tx,
            captured,
            speaking_rx,
            level_rx,
            incoming,
        });

        Ok(Self {
            stop,
            muted,
            cam_on,
            relay,
            transport,
            video_out,
            audio,
            video_effects: cfg.video_effects,
            members,
            own_uid: cfg.own_short,
            is_callee,
            core_config: cfg.core_config,
            threads,
        })
    }

    pub fn set_group_members(&self, uids: &[u32]) {
        let mut list = uids.to_vec();
        if self.own_uid != 0 {
            list.push(self.own_uid);
        }
        list.sort_unstable();
        list.dedup();
        self.transport.set_allowed_ssrcs(list.iter().copied());
        if let Ok(mut guard) = self.members.lock() {
            *guard = list.clone();
        }
        if let Some((include_self, peer_mask)) =
            subscriber_config_with(&self.core_config, self.is_callee)
        {
            let _ = self
                .relay
                .send_group_subscribers(self.own_uid, &list, include_self, peer_mask);
        }
    }

    pub fn set_muted(&self, on: bool) {
        self.muted.store(on, Ordering::Relaxed);
        if let Ok(guard) = self.audio.lock()
            && let Some(audio) = guard.as_ref()
        {
            audio.set_muted(on);
        }
    }

    pub fn set_speaker_off(&self, on: bool) {
        if let Ok(guard) = self.audio.lock()
            && let Some(audio) = guard.as_ref()
        {
            audio.set_speaker_off(on);
        }
    }

    pub fn cam_flag(&self) -> Arc<AtomicBool> {
        self.cam_on.clone()
    }

    pub fn set_camera_on(&self, on: bool) {
        self.cam_on.store(on, Ordering::Relaxed);
        let _ = self
            .relay
            .send_req_forward_camera(on, if on { 0 } else { 9 });
    }

    pub fn relay_video_control(&self, extra: &str) {
        let _ = self.relay.send_group_video_control(extra);
    }

    pub fn set_audio_device(&self, kind: &str, id: &str) {
        if let Ok(guard) = self.audio.lock()
            && let Some(audio) = guard.as_ref()
        {
            match kind {
                "mic" => audio.set_input_device(id),
                "speaker" => audio.set_output_device(id),
                _ => {}
            }
        }
    }

    pub fn set_noise_suppression(&self, on: bool) {
        if let Ok(guard) = self.audio.lock()
            && let Some(audio) = guard.as_ref()
        {
            audio.set_noise_suppression(on);
        }
    }

    pub fn set_video_effects(&self, effects: VideoEffectsConfig) {
        if let Ok(mut guard) = self.video_effects.lock() {
            *guard = effects;
        }
    }

    pub fn stats(&self) -> (u32, u32) {
        self.transport.stats()
    }

    pub fn stop_flag(&self) -> Arc<AtomicBool> {
        self.stop.clone()
    }

    pub fn video_sender(&self) -> std::sync::mpsc::SyncSender<(Vec<u8>, bool, Option<u64>)> {
        self.video_out.clone()
    }

    pub fn relay_addr(&self) -> Option<SocketAddr> {
        self.relay.server()
    }

    pub fn stop(&mut self) {
        if self.stop.swap(true, Ordering::Relaxed) {
            return;
        }
        self.transport.send_bye();
        let audio_opt = self.audio.lock().ok().and_then(|mut g| g.take());
        let handles: Vec<JoinHandle<()>> = std::mem::take(&mut self.threads);
        if audio_opt.is_some() || !handles.is_empty() {
            std::thread::spawn(move || {
                if let Some(audio) = audio_opt {
                    audio.stop();
                }
                for handle in handles {
                    let _ = handle.join();
                }
            });
        }
    }
}

impl Drop for GroupMediaRunner {
    fn drop(&mut self) {
        self.stop();
    }
}
