//! Pre-call audio device testing, camera preview with local video effects, and
//! live call noise-suppression / video-effects propagation for [`CallsService`].

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use zalo_domain::events::DomainEvent;
use zalo_domain::i18n::t;
use zalo_domain::model::call::{DevicePrefs, VideoEffectsConfig};
use zalo_media::audio::test_session::AudioTestSession;
use zalo_media::video::capture::{RawCameraKiller, RawCameraStream};
use zalo_media::video::effects::{PresetBgLoader, VideoEffectsProcessor, apply_video_effects};
use zalo_rtc::RtcHost;

use super::CallsService;
use crate::context::EngineContext;
use crate::media::vbg_download::installed_selfie_seg_model_path;

pub(crate) const SETTINGS_CAM_PREVIEW_SLOT: &str = "settings-cam-preview";
const PREVIEW_WIDTH: u32 = 640;
const PREVIEW_HEIGHT: u32 = 480;
const PREVIEW_FPS: u32 = 20;

/// Instance-owned worker handle for Settings webcam preview.
pub(crate) struct CameraPreviewHandle {
    stop: Arc<AtomicBool>,
    effects: Arc<Mutex<VideoEffectsConfig>>,
    seg_model_path: Arc<Mutex<Option<PathBuf>>>,
    killer: Arc<Mutex<Option<RawCameraKiller>>>,
    worker: Mutex<Option<thread::JoinHandle<()>>>,
}

impl CameraPreviewHandle {
    pub(crate) fn stop_and_join(&self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Ok(mut k) = self.killer.lock()
            && let Some(killer) = k.take()
        {
            drop(k);
            killer.kill();
        }
        if let Ok(mut w) = self.worker.lock()
            && let Some(handle) = w.take()
        {
            let _ = handle.join();
        }
    }
}

impl Drop for CameraPreviewHandle {
    fn drop(&mut self) {
        self.stop_and_join();
    }
}

fn preset_bg_loader() -> PresetBgLoader {
    Arc::new(|preset| zaly_assets::backgrounds::preset_bytes(preset.id()))
}

impl EngineContext {
    fn has_active_call(&self) -> bool {
        self.is_one_to_one_active() || self.is_group_active()
    }

    fn active_call_conflict_error(&self) -> String {
        t(
            self.lang(),
            "Không thể kiểm tra thiết bị khi đang có cuộc gọi hoạt động.",
            "Cannot test audio or camera while a call is active.",
        )
        .to_string()
    }

    fn ensure_audio_test_session(&self) -> Arc<AudioTestSession> {
        if let Ok(guard) = self.audio_test.lock()
            && let Some(existing) = guard.as_ref()
        {
            return existing.clone();
        }
        let sid = self.audio_test_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let expected_gen = self.current_session_gen();
        let bus_lvl = self.event_bus.clone();
        let gen_lvl = self.session_gen.clone();
        let bus_st = self.event_bus.clone();
        let gen_st = self.session_gen.clone();
        let ns = self.noise_suppression_enabled();

        let session = Arc::new(AudioTestSession::new(
            sid,
            ns,
            move |session_id, rms| {
                if gen_lvl.load(Ordering::SeqCst) == expected_gen {
                    bus_lvl.emit(DomainEvent::AudioTestLevel { session_id, rms });
                }
            },
            move |session_id, phase| {
                if gen_st.load(Ordering::SeqCst) == expected_gen {
                    bus_st.emit(DomainEvent::AudioTestState { session_id, phase });
                }
            },
        ));
        if let Ok(mut guard) = self.audio_test.lock() {
            if let Some(existing) = guard.as_ref() {
                return existing.clone();
            }
            *guard = Some(session.clone());
        }
        session
    }
}

impl<'a> CallsService<'a> {
    /// Synchronize `ShellSettings` device selections into `zcall-devices.json`.
    pub fn sync_device_prefs(&self, input: &str, output: &str, camera: &str) {
        zalo_rtc::devices::save_audio_device_pref(&self.ctx.data_dir, Some(input), Some(output));
        zalo_rtc::devices::save_camera_device_pref(&self.ctx.data_dir, camera);
    }

    /// Read persisted device preferences from `zcall-devices.json`.
    pub fn read_device_prefs(&self) -> DevicePrefs {
        zalo_rtc::devices::load_device_prefs(&self.ctx.data_dir)
    }

    /// Return the effective microphone noise suppression state (honoring `ZALY_CALL_NOISE_SUPPRESSION`).
    pub fn noise_suppression_enabled(&self) -> bool {
        self.ctx.noise_suppression_enabled()
    }

    /// Update microphone noise suppression state, propagating live to active 1:1/group calls
    /// and any active pre-call [`AudioTestSession`].
    pub fn set_call_noise_suppression(&self, enabled: bool) -> bool {
        let effective = self
            .ctx
            .app_config
            .call_noise_suppression_override
            .unwrap_or(enabled);
        self.ctx
            .call_noise_suppression
            .store(effective, Ordering::Relaxed);
        let _ = zalo_rtc::one_to_one::set_noise_suppression(&self.ctx.call, effective);
        let _ = zalo_rtc::group::set_noise_suppression(&self.ctx.group, effective);
        if let Ok(guard) = self.ctx.audio_test.lock()
            && let Some(sess) = guard.as_ref()
        {
            sess.set_noise_suppression(effective);
        }
        effective
    }

    /// Return the current configured camera [`VideoEffectsConfig`].
    pub fn video_effects(&self) -> VideoEffectsConfig {
        self.ctx.video_effects()
    }

    /// Update camera [`VideoEffectsConfig`], propagating live to active 1:1/group calls and
    /// any active Settings webcam preview.
    pub async fn set_call_video_effects(&self, cfg: VideoEffectsConfig) -> Result<(), String> {
        if let Ok(mut guard) = self.ctx.call_video_effects.lock() {
            *guard = cfg.clone();
        }
        let _ = zalo_rtc::one_to_one::set_video_effects(&self.ctx.call, cfg.clone());
        self.update_camera_preview_effects(cfg.clone());
        zalo_rtc::group::set_video_effects(&self.host(), &self.ctx.group, cfg).await
    }

    /// Play a warm harmonic test chime through `output_dev` (emits `AudioTestState` & `AudioTestLevel`).
    pub fn test_speaker_chime(&self, output_dev: &str) -> Result<(), String> {
        if self.ctx.has_active_call() {
            return Err(self.ctx.active_call_conflict_error());
        }
        let resolved = if output_dev.trim().is_empty() {
            self.default_audio_devices().1
        } else {
            output_dev.trim().to_string()
        };
        let sess = self.ctx.ensure_audio_test_session();
        sess.start_speaker_chime(&resolved);
        Ok(())
    }

    /// Record 4 seconds of microphone PCM from `input_dev` for original vs denoised comparison.
    pub fn start_mic_record_4s(&self, input_dev: &str) -> Result<(), String> {
        if self.ctx.has_active_call() {
            return Err(self.ctx.active_call_conflict_error());
        }
        let resolved = if input_dev.trim().is_empty() {
            self.default_audio_devices().0
        } else {
            input_dev.trim().to_string()
        };
        let sess = self.ctx.ensure_audio_test_session();
        sess.start_record_4s(&resolved);
        Ok(())
    }

    /// Play back the 4-second recorded clip (original or noise-suppressed) through `output_dev`.
    pub fn play_recorded_compare(&self, denoised: bool, output_dev: &str) -> Result<(), String> {
        if self.ctx.has_active_call() {
            return Err(self.ctx.active_call_conflict_error());
        }
        let resolved = if output_dev.trim().is_empty() {
            self.default_audio_devices().1
        } else {
            output_dev.trim().to_string()
        };
        let sess = self.ctx.ensure_audio_test_session();
        sess.play_recorded_compare(denoised, &resolved)
            .map_err(|e| e.to_string())
    }

    /// Start real-time microphone -> denoiser -> speaker loopback monitoring.
    pub fn start_audio_loopback(
        &self,
        input_dev: &str,
        output_dev: &str,
        noise_suppression: bool,
    ) -> Result<(), String> {
        if self.ctx.has_active_call() {
            return Err(self.ctx.active_call_conflict_error());
        }
        let in_dev = if input_dev.trim().is_empty() {
            self.default_audio_devices().0
        } else {
            input_dev.trim().to_string()
        };
        let out_dev = if output_dev.trim().is_empty() {
            self.default_audio_devices().1
        } else {
            output_dev.trim().to_string()
        };
        let effective_ns = self
            .ctx
            .app_config
            .call_noise_suppression_override
            .unwrap_or(noise_suppression);
        let sess = self.ctx.ensure_audio_test_session();
        sess.start_loopback(&in_dev, &out_dev, effective_ns);
        Ok(())
    }

    /// Toggle noise suppression live on the active [`AudioTestSession`].
    pub fn set_audio_test_noise_suppression(&self, enabled: bool) -> bool {
        let effective = self
            .ctx
            .app_config
            .call_noise_suppression_override
            .unwrap_or(enabled);
        if let Ok(guard) = self.ctx.audio_test.lock()
            && let Some(sess) = guard.as_ref()
        {
            sess.set_noise_suppression(effective);
        }
        effective
    }

    /// Stop any active speaker chime, 4s mic recording, comparison playback, or loopback monitor.
    pub fn stop_audio_test(&self) {
        if let Ok(guard) = self.ctx.audio_test.lock()
            && let Some(sess) = guard.as_ref()
        {
            let sess = sess.clone();
            drop(guard);
            sess.stop();
        }
    }

    /// Start Settings webcam preview publishing processed RGB24 frames into `FrameHub`
    /// slot `"settings-cam-preview"` and emitting `DomainEvent::CameraPreviewFrame`.
    pub fn start_camera_preview(
        &self,
        device: &str,
        cfg: VideoEffectsConfig,
    ) -> Result<(), String> {
        let _lifecycle = self
            .ctx
            .cam_preview_lifecycle
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if self.ctx.has_active_call() {
            return Err(self.ctx.active_call_conflict_error());
        }
        self.ctx.stop_camera_preview_inner();

        if let Ok(mut g) = self.ctx.call_video_effects.lock() {
            *g = cfg.clone();
        }
        let resolved_dev = if device.trim().is_empty() {
            self.default_video_device()
        } else {
            device.trim().to_string()
        };
        if resolved_dev.is_empty() {
            return Err(t(
                self.ctx.lang(),
                "Không tìm thấy thiết bị camera khả dụng.",
                "No available camera device found.",
            )
            .to_string());
        }

        let mut raw =
            RawCameraStream::open(&resolved_dev, PREVIEW_WIDTH, PREVIEW_HEIGHT, PREVIEW_FPS)
                .map_err(|e| format!("failed to open camera preview: {e}"))?;
        let killer = Arc::new(Mutex::new(Some(raw.killer())));
        let stop = Arc::new(AtomicBool::new(false));
        let effects = Arc::new(Mutex::new(cfg));
        let seg_model_path = Arc::new(Mutex::new(installed_selfie_seg_model_path(
            &self.ctx.data_dir,
        )));

        let stop_bg = stop.clone();
        let effects_bg = effects.clone();
        let seg_bg = seg_model_path.clone();
        let frames = self.ctx.frames.clone();
        let bus = self.ctx.event_bus.clone();
        let session_gen = self.ctx.session_gen.clone();
        let expected_gen = self.ctx.current_session_gen();
        let preview_seq_gen = self.ctx.cam_preview_seq.clone();
        let my_preview_seq = preview_seq_gen.fetch_add(1, Ordering::SeqCst) + 1;

        let worker = thread::spawn(move || {
            let initial_seg = seg_bg.lock().ok().and_then(|g| g.clone());
            let mut proc =
                VideoEffectsProcessor::new(initial_seg.clone(), Some(preset_bg_loader()));
            let mut last_seg = initial_seg;
            let mut buf = vec![0u8; raw.frame_byte_len()];
            let w = raw.width();
            let h = raw.height();

            while !stop_bg.load(Ordering::Relaxed)
                && session_gen.load(Ordering::SeqCst) == expected_gen
                && preview_seq_gen.load(Ordering::SeqCst) == my_preview_seq
            {
                match raw.read_frame(&mut buf) {
                    Ok(true) => {
                        let cur_seg = seg_bg.lock().ok().and_then(|g| g.clone());
                        if cur_seg != last_seg {
                            proc.set_seg_model_path(cur_seg.clone());
                            last_seg = cur_seg;
                        }
                        let cur_cfg = effects_bg.lock().map(|g| g.clone()).unwrap_or_default();
                        if let zalo_media::video::effects::VirtualBgApplyStatus::Fallback(reason) =
                            apply_video_effects(&mut buf, w, h, &cur_cfg, &mut proc)
                            && session_gen.load(Ordering::SeqCst) == expected_gen
                        {
                            bus.emit(DomainEvent::VideoEffectsFallback { reason });
                        }
                        let seq = frames.store_rgb(SETTINGS_CAM_PREVIEW_SLOT, w, h, buf.clone());
                        bus.emit(DomainEvent::CameraPreviewFrame {
                            seq,
                            width: w,
                            height: h,
                        });
                    }
                    Ok(false) | Err(_) => break,
                }
            }
            raw.stop();
        });

        let handle = CameraPreviewHandle {
            stop,
            effects,
            seg_model_path,
            killer,
            worker: Mutex::new(Some(worker)),
        };
        if let Ok(mut slot) = self.ctx.cam_preview.lock() {
            *slot = Some(handle);
        }
        Ok(())
    }

    /// Update live video effects (and newly installed segmentation model path) on the active
    /// Settings webcam preview without restarting the camera stream.
    pub fn update_camera_preview_effects(&self, cfg: VideoEffectsConfig) {
        if let Ok(mut g) = self.ctx.call_video_effects.lock() {
            *g = cfg.clone();
        }
        let installed_seg = installed_selfie_seg_model_path(&self.ctx.data_dir);
        if let Ok(slot) = self.ctx.cam_preview.lock()
            && let Some(handle) = slot.as_ref()
        {
            if let Ok(mut ef) = handle.effects.lock() {
                *ef = cfg;
            }
            if let Ok(mut seg) = handle.seg_model_path.lock() {
                *seg = installed_seg;
            }
        }
    }

    /// Stop Settings webcam preview and clear its frame from `FrameHub`.
    pub fn stop_camera_preview(&self) {
        let _lifecycle = self
            .ctx
            .cam_preview_lifecycle
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.ctx.stop_camera_preview_inner();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use zalo_domain::config::{ZaloCoreConfig, ZalyAppConfig};
    use zalo_domain::model::call::{VideoFilter, VirtualBgMode, VirtualBgPreset};
    use zalo_rtc::RtcHost;

    use crate::ZaloEngine;
    use crate::context::{GuardedRtcHost, NoopDiskSpacePort};

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "zalo-engine-calls-preview-{tag}-{}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn noise_suppression_env_override_governs_rtc_host_and_setter() {
        let dir = temp_dir("ns-override");
        let mut map = BTreeMap::new();
        map.insert("ZALY_CALL_NOISE_SUPPRESSION".into(), "false".into());
        let app_cfg = ZalyAppConfig::from_map(&map, None);
        let engine = ZaloEngine::new(
            dir.clone(),
            Arc::new(NoopDiskSpacePort),
            ZaloCoreConfig::default(),
            app_cfg,
        )
        .unwrap();
        let ctx = engine.context();

        assert!(!ctx.noise_suppression_enabled());
        // Attempting to enable must still honor explicit env override false.
        assert!(!engine.calls().set_call_noise_suppression(true));
        assert!(!ctx.noise_suppression_enabled());

        let guarded = GuardedRtcHost {
            ctx: ctx.clone(),
            guard: ctx.session_guard(),
        };
        assert!(!guarded.noise_suppression_enabled());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn device_prefs_sync_and_video_effects_propagate_to_rtc_host() {
        let dir = temp_dir("prefs-effects");
        let engine = ZaloEngine::new_headless(dir.clone()).unwrap();
        let calls = engine.calls();

        // Default noise suppression when env override is absent is true, and can toggle.
        assert!(calls.noise_suppression_enabled());
        assert!(!calls.set_call_noise_suppression(false));
        assert!(!calls.noise_suppression_enabled());
        assert!(calls.set_call_noise_suppression(true));

        calls.sync_device_prefs("mic-1", "spk-2", "/dev/video2");
        let prefs = calls.read_device_prefs();
        assert_eq!(prefs.mic, "mic-1");
        assert_eq!(prefs.speaker, "spk-2");
        assert_eq!(prefs.camera, "/dev/video2");

        let cfg = zalo_domain::model::call::VideoEffectsConfig {
            mirror: false,
            filter: VideoFilter::Crisp,
            virtual_bg: VirtualBgMode::Preset(VirtualBgPreset::Studio),
            custom_bg_path: None,
        };
        calls.update_camera_preview_effects(cfg.clone());
        assert_eq!(engine.context().video_effects(), cfg);
        assert_eq!(
            engine.context().selfie_seg_model_path(),
            dir.join("models").join("selfie_seg_v1").join("model.onnx")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stop_camera_preview_joins_worker_and_serializes_lifecycle() {
        use std::sync::atomic::AtomicBool;
        use std::time::Duration;

        let dir = temp_dir("cam-preview-teardown");
        let engine = ZaloEngine::new_headless(dir.clone()).unwrap();
        let ctx = engine.context().clone();

        let worker_finished = Arc::new(AtomicBool::new(false));
        let worker_finished_bg = worker_finished.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();

        let worker = std::thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(5));
            }
            std::thread::sleep(Duration::from_millis(30));
            worker_finished_bg.store(true, Ordering::SeqCst);
        });

        ctx.frames
            .store_rgb(SETTINGS_CAM_PREVIEW_SLOT, 2, 2, vec![0u8; 12]);
        *ctx.cam_preview.lock().unwrap() = Some(CameraPreviewHandle {
            stop,
            effects: Arc::new(Mutex::new(Default::default())),
            seg_model_path: Arc::new(Mutex::new(None)),
            killer: Arc::new(Mutex::new(None)),
            worker: Mutex::new(Some(worker)),
        });

        // Concurrent caller attempting stop_device_tests must block until stop_camera_preview
        // completes stop_and_join().
        let ctx_other = ctx.clone();
        let finished_other = worker_finished.clone();
        let join_other = std::thread::spawn(move || {
            ctx_other.stop_device_tests();
            assert!(finished_other.load(Ordering::SeqCst));
        });

        engine.calls().stop_camera_preview();
        assert!(worker_finished.load(Ordering::SeqCst));
        assert!(ctx.frames.get(SETTINGS_CAM_PREVIEW_SLOT).is_none());
        join_other.join().unwrap();

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn set_camera_for_call_and_unload_ocr_model_behave_safely() {
        let dir = temp_dir("cam-guard-ocr");
        let engine = ZaloEngine::new_headless(dir.clone()).unwrap();
        // No active call -> call_id mismatch returns false / Ok(()) cleanly without mutating state.
        assert!(!engine.calls().set_camera_for_call(Some("12345"), false));
        engine
            .calls()
            .group_set_camera_for_call(Some("grp-1"), false)
            .await
            .expect("group_set_camera_for_call");
        assert!(!engine.unload_ocr_model());
        assert!(!engine.unload_ocr_model_if_idle(std::time::Duration::from_secs(45)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
