//! Notification sounds and call ringtones management and playback.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use serde_json::Value;
use zalo_domain::config::{ZaloCoreConfig, ZalyAppConfig};
use zalo_domain::error::{DomainError, DomainResult};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model::settings::{ShellSettings, sanitize_sound_file_name};
use zalo_domain::paths::call_engine_config_dir_from;
#[cfg(not(target_os = "macos"))]
use zalo_domain::paths::sounds_dir_from;
use zalo_domain::ports::platform::{SoundItem, SoundPort};

/// Synthesized fallback two-tone WAV filename.
pub const PLACEHOLDER_FILE: &str = "noti-default.wav";

/// Bundled Mixkit sound pack (Mixkit Free License).
const BUNDLED_SOUNDS: &[(&str, &[u8])] = zaly_assets::sounds::BUNDLED_SOUNDS;

pub const PLACEHOLDER_README: &str = "\
Zaly sounds
============
Drop audio files into this directory (ASCII/simple names without special characters,
only alphanumeric, '.', '_', '-', or space, up to 128 characters):

  noti-<name>.mp3|wav|ogg     -> notification sounds (Settings > Notifications)
  ringtone-<name>.mp3         -> incoming call ringtones
                                 (call engine reads za-setup.json -> key `ringtone`)

noti-default.wav is a code-synthesized \"ding\" tone (placeholder, not a Zalo asset).
";

/// Shared instance-owned playback synchronization state (zero global statics).
#[derive(Debug, Default)]
pub struct SoundPlaybackState {
    pub(crate) preview_child: Mutex<Option<std::process::Child>>,
    pub(crate) preview_gen: AtomicU64,
    pub(crate) ring_active: AtomicBool,
    pub(crate) ring_gen: AtomicU64,
    pub(crate) ring_child: Mutex<Option<(u64, std::process::Child)>>,
    #[cfg(not(target_os = "windows"))]
    pub(crate) oneshot_children: Mutex<Vec<std::process::Child>>,
    #[cfg(not(target_os = "windows"))]
    pub(crate) reaper_running: AtomicBool,
    #[cfg(target_os = "windows")]
    pub(crate) mci_seq: AtomicU64,
    #[cfg(target_os = "windows")]
    pub(crate) preview_active: AtomicBool,
}

impl SoundPlaybackState {
    pub fn new() -> Self {
        Self {
            preview_child: Mutex::new(None),
            preview_gen: AtomicU64::new(0),
            ring_active: AtomicBool::new(false),
            ring_gen: AtomicU64::new(0),
            ring_child: Mutex::new(None),
            #[cfg(not(target_os = "windows"))]
            oneshot_children: Mutex::new(Vec::new()),
            #[cfg(not(target_os = "windows"))]
            reaper_running: AtomicBool::new(false),
            #[cfg(target_os = "windows")]
            mci_seq: AtomicU64::new(1),
            #[cfg(target_os = "windows")]
            preview_active: AtomicBool::new(false),
        }
    }
}

impl Drop for SoundPlaybackState {
    fn drop(&mut self) {
        self.ring_gen.fetch_add(1, Ordering::SeqCst);
        self.ring_active.store(false, Ordering::SeqCst);
        self.preview_gen.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut g) = self.preview_child.lock()
            && let Some(mut c) = g.take()
        {
            let _ = c.kill();
            let _ = c.wait();
        }
        if let Ok(mut g) = self.ring_child.lock()
            && let Some((_, mut c)) = g.take()
        {
            let _ = c.kill();
            let _ = c.wait();
        }
        #[cfg(not(target_os = "windows"))]
        if let Ok(mut list) = self.oneshot_children.lock() {
            for mut c in list.drain(..) {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
    }
}

/// Returns `true` only if ringtone playback is still active for `generation`.
pub(crate) fn ring_should_continue(state: &SoundPlaybackState, generation: u64) -> bool {
    state.ring_active.load(Ordering::SeqCst) && state.ring_gen.load(Ordering::SeqCst) == generation
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn track_oneshot_child(state: &Arc<SoundPlaybackState>, child: std::process::Child) {
    const MAX_CONCURRENT_ONESHOTS: usize = 8;
    if let Ok(mut list) = state.oneshot_children.lock() {
        list.retain_mut(|c| matches!(c.try_wait(), Ok(None)));
        while list.len() >= MAX_CONCURRENT_ONESHOTS {
            let mut oldest = list.remove(0);
            let _ = oldest.kill();
            let _ = oldest.wait();
        }
        list.push(child);
    } else {
        let mut c = child;
        let _ = c.kill();
        let _ = c.wait();
        return;
    }

    if !state.reaper_running.swap(true, Ordering::SeqCst) {
        let state_bg = Arc::clone(state);
        if std::thread::Builder::new()
            .name("zaly-sound-reaper".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(std::time::Duration::from_millis(250));
                    let empty = if let Ok(mut list) = state_bg.oneshot_children.lock() {
                        list.retain_mut(|c| matches!(c.try_wait(), Ok(None)));
                        list.is_empty()
                    } else {
                        true
                    };
                    if empty {
                        state_bg.reaper_running.store(false, Ordering::SeqCst);
                        // Re-check after clearing flag to avoid missing a concurrent push.
                        let still_empty = state_bg
                            .oneshot_children
                            .lock()
                            .map(|l| l.is_empty())
                            .unwrap_or(true);
                        if still_empty || state_bg.reaper_running.swap(true, Ordering::SeqCst) {
                            break;
                        }
                    }
                }
            })
            .is_err()
        {
            state.reaper_running.store(false, Ordering::SeqCst);
        }
    }
}

/// Instance-owned sound management and playback service implementing [`SoundPort`].
#[derive(Clone, Debug)]
pub struct SoundService {
    sounds_dir: Option<PathBuf>,
    call_engine_config_dir: Option<PathBuf>,
    playback: Arc<SoundPlaybackState>,
}

impl SoundService {
    pub fn new(sounds_dir: PathBuf, call_engine_config_dir: PathBuf) -> Self {
        Self {
            sounds_dir: (!sounds_dir.as_os_str().is_empty()).then_some(sounds_dir),
            call_engine_config_dir: (!call_engine_config_dir.as_os_str().is_empty())
                .then_some(call_engine_config_dir),
            playback: Arc::new(SoundPlaybackState::new()),
        }
    }

    pub fn from_configs(app_config: &ZalyAppConfig, core_config: &ZaloCoreConfig) -> Self {
        Self {
            sounds_dir: resolve_sounds_dir(app_config.sounds_dir.clone()).ok(),
            call_engine_config_dir: resolve_call_engine_config_dir(
                core_config.user_data_dir.clone(),
            )
            .ok(),
            playback: Arc::new(SoundPlaybackState::new()),
        }
    }

    /// Ensure the sounds directory, bundled Mixkit tracks, and fallback WAV exist on disk.
    ///
    /// No-ops safely when the sounds directory could not be resolved to an absolute path.
    pub fn prepare(&self) {
        if let Some(ref dir) = self.sounds_dir {
            prepare(dir);
        }
    }

    pub fn sounds_dir_path(&self) -> Option<&Path> {
        self.sounds_dir.as_deref()
    }

    pub fn call_engine_config_dir(&self) -> Option<&Path> {
        self.call_engine_config_dir.as_deref()
    }

    /// Update the active ringtone in `za-setup.json` after validating the filename.
    pub fn set_ringtone(&self, file: &str) -> Result<(), String> {
        let Some(ref cfg_dir) = self.call_engine_config_dir else {
            return Err("Call engine config directory is unavailable".into());
        };
        if file.is_empty() {
            update_setup_key(cfg_dir, "ringtone", None);
            return Ok(());
        }
        if !is_safe_sound_name(file) || !file.ends_with(".mp3") {
            return Err("Invalid ringtone filename".into());
        }
        let Some(ref sounds_dir) = self.sounds_dir else {
            return Err("Sounds directory is unavailable".into());
        };
        let src = sounds_dir.join(file);
        if !src.is_file() {
            return Err("Sound file not found".into());
        }
        update_setup_key(cfg_dir, "ringtone", Some(file));
        Ok(())
    }

    /// Best-effort mirror of the selected ringtone into `za-setup.json`.
    pub fn sync_ringtone_setting(&self, ringtone: &str) {
        let _ = self.set_ringtone(ringtone);
    }

    /// Play a one-shot notification sound file if resolved from settings or directory.
    pub fn play_notification_sound(&self, settings: &ShellSettings) {
        if let Some(ref dir) = self.sounds_dir
            && let Some(file) = resolve_notification_sound(dir, settings)
        {
            play_oneshot(&file, &self.playback);
        }
    }

    /// Preview a specific local audio file path (interrupting any active preview).
    /// Rejects non-absolute paths, URI schemes, symlinks, and playlist/manifest payloads.
    pub fn play_preview_path(&self, file: &Path) {
        self.stop_preview();
        if !is_valid_local_audio_file(file) {
            return;
        }
        play_preview_impl(file, &self.playback);
    }

    /// Stop any currently playing preview sound.
    pub fn stop_preview(&self) {
        self.playback.preview_gen.fetch_add(1, Ordering::SeqCst);
        #[cfg(target_os = "windows")]
        self.playback.preview_active.store(false, Ordering::SeqCst);
        if let Ok(mut g) = self.playback.preview_child.lock()
            && let Some(mut child) = g.take()
        {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    /// Returns `true` while a preview / voice playback process is actively playing.
    pub fn is_preview_playing(&self) -> bool {
        #[cfg(target_os = "windows")]
        {
            self.playback.preview_active.load(Ordering::SeqCst)
        }
        #[cfg(not(target_os = "windows"))]
        {
            if let Ok(mut g) = self.playback.preview_child.lock()
                && let Some(child) = g.as_mut()
            {
                match child.try_wait() {
                    Ok(None) => return true,
                    Ok(Some(_)) | Err(_) => {
                        *g = None;
                    }
                }
            }
            false
        }
    }
}

impl SoundPort for SoundService {
    fn sounds_dir(&self) -> PathBuf {
        self.sounds_dir.clone().unwrap_or_else(|| {
            if cfg!(windows) {
                PathBuf::from(r"\\?\NUL\zaly-sounds-unavailable")
            } else {
                PathBuf::from("/dev/null/zaly-sounds-unavailable")
            }
        })
    }

    fn list_sounds(&self, prefix: &str, lang: Lang) -> Vec<SoundItem> {
        let Some(ref dir) = self.sounds_dir else {
            return Vec::new();
        };
        list_by_prefix(&list_dir_names(dir), prefix, lang)
    }

    fn play_notification(&self, settings: &ShellSettings) {
        self.play_notification_sound(settings);
    }

    fn play_preview(&self, file_name: &str) {
        let Some(ref dir) = self.sounds_dir else {
            return;
        };
        let safe = sanitize_sound_file_name(file_name);
        if safe.is_empty() {
            return;
        }
        let path = dir.join(safe);
        if path.is_file() {
            self.play_preview_path(&path);
        }
    }

    fn start_ringtone_loop(&self, settings: &ShellSettings) {
        if !settings.sound {
            return;
        }
        if self.playback.ring_active.swap(true, Ordering::SeqCst) {
            return;
        }
        let generation = self.playback.ring_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let Some(ref dir) = self.sounds_dir else {
            self.playback.ring_gen.fetch_add(1, Ordering::SeqCst);
            self.playback.ring_active.store(false, Ordering::SeqCst);
            return;
        };
        let Some(file) = resolve_ringtone_sound(dir, settings) else {
            self.playback.ring_gen.fetch_add(1, Ordering::SeqCst);
            self.playback.ring_active.store(false, Ordering::SeqCst);
            return;
        };
        if !is_valid_local_audio_file(&file) {
            self.playback.ring_gen.fetch_add(1, Ordering::SeqCst);
            self.playback.ring_active.store(false, Ordering::SeqCst);
            return;
        }
        start_ringtone_loop_impl(file, Arc::clone(&self.playback), generation);
    }

    fn stop_ringtone_loop(&self) {
        self.playback.ring_gen.fetch_add(1, Ordering::SeqCst);
        self.playback.ring_active.store(false, Ordering::SeqCst);
        if let Ok(mut g) = self.playback.ring_child.lock()
            && let Some((_, mut child)) = g.take()
        {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Resolve the OS-specific user sounds directory, honoring an explicit `ZALY_SOUNDS_DIR` override.
pub fn resolve_sounds_dir(override_dir: Option<PathBuf>) -> DomainResult<PathBuf> {
    if let Some(dir) = override_dir.filter(|p| !p.as_os_str().is_empty()) {
        if !dir.is_absolute() {
            return Err(DomainError::Config(
                "ZALY_SOUNDS_DIR must be an absolute path".into(),
            ));
        }
        return Ok(dir);
    }
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty() && p.is_absolute())
            .ok_or_else(|| {
                DomainError::Config("cannot determine absolute HOME for sounds".into())
            })?;
        Ok(home
            .join("Library")
            .join("Application Support")
            .join("zaly")
            .join("sounds"))
    }
    #[cfg(not(target_os = "macos"))]
    {
        #[cfg(target_os = "windows")]
        if let Some(p) = std::env::var_os("APPDATA")
            .or_else(|| std::env::var_os("LOCALAPPDATA"))
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
        {
            return Ok(p.join("zaly").join("sounds"));
        }
        let xdg = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from);
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from);
        sounds_dir_from(None, xdg, home)
    }
}

/// Resolve call-engine config directory from explicit inputs (`ZALO_USER_DATA`, `XDG_CONFIG_HOME`,
/// `HOME`), requiring absolute paths and never falling back to a CWD-relative `.config`.
pub fn resolve_call_engine_config_dir_from(
    zalo_user_data: Option<PathBuf>,
    xdg_config_home: Option<PathBuf>,
    home: Option<PathBuf>,
) -> DomainResult<PathBuf> {
    if let Some(explicit) = zalo_user_data.filter(|p| !p.as_os_str().is_empty()) {
        if !explicit.is_absolute() {
            return Err(DomainError::Config(
                "ZALO_USER_DATA must be an absolute path".into(),
            ));
        }
        return Ok(explicit);
    }
    let base = xdg_config_home
        .clone()
        .filter(|p| !p.as_os_str().is_empty() && p.is_absolute())
        .or_else(|| {
            home.clone()
                .filter(|p| !p.as_os_str().is_empty() && p.is_absolute())
                .map(|h| h.join(".config"))
        });
    if let Some(base) = base {
        for name in ["ZaloData", "Zalo", "Zaly"] {
            let cand = base.join(name);
            if cand.is_dir() {
                return Ok(cand);
            }
        }
    }
    call_engine_config_dir_from(None, xdg_config_home, home)
}

/// Resolve call-engine config directory (`ZALO_USER_DATA` or XDG config directory).
pub fn resolve_call_engine_config_dir(zalo_user_data: Option<PathBuf>) -> DomainResult<PathBuf> {
    let xdg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    resolve_call_engine_config_dir_from(zalo_user_data, xdg, home)
}

/// Verify that `path` is a local regular file (no URI schemes, no relative paths, no symlinks)
/// whose magic bytes match a supported audio container (never playlists or streaming manifests).
pub fn is_valid_local_audio_file(path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    let raw_s = path.to_string_lossy();
    if raw_s.contains("://") {
        return false;
    }
    let Ok(md) = fs::symlink_metadata(path) else {
        return false;
    };
    if md.file_type().is_symlink() || !md.is_file() || md.len() < 4 {
        return false;
    }
    let Ok(file) = fs::File::open(path) else {
        return false;
    };
    let mut hdr = [0u8; 16];
    let Ok(n) = file.take(16).read(&mut hdr) else {
        return false;
    };
    is_valid_audio_magic(&hdr[..n])
}

/// Check magic bytes of a supported local audio container (`wav`, `ogg`, `flac`, `mp3`, `m4a`, `webm`, `amr`).
pub fn is_valid_audio_magic(h: &[u8]) -> bool {
    if h.len() >= 12 && &h[0..4] == b"RIFF" && &h[8..12] == b"WAVE" {
        return true;
    }
    if h.len() >= 4 && &h[0..4] == b"OggS" {
        return true;
    }
    if h.len() >= 4 && &h[0..4] == b"fLaC" {
        return true;
    }
    if h.len() >= 5 && &h[0..5] == b"#!AMR" {
        return true;
    }
    if h.len() >= 12 && &h[4..8] == b"ftyp" {
        return true;
    }
    if h.len() >= 4 && &h[0..4] == b"\x1A\x45\xDF\xA3" {
        return true;
    }
    if h.len() >= 3 && &h[0..3] == b"ID3" {
        return true;
    }
    h.len() >= 2 && h[0] == 0xFF && (h[1] & 0xE0) == 0xE0
}

/// Validate a bare audio filename (no path traversal, supported `.mp3`/`.wav`/`.ogg` extension).
pub fn is_safe_sound_name(name: &str) -> bool {
    if name.is_empty()
        || name.len() > 128
        || name.starts_with('.')
        || Path::new(name)
            .file_name()
            .map(|s| s != name)
            .unwrap_or(true)
    {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    let ext_ok = ["mp3", "wav", "ogg"]
        .iter()
        .any(|e| lower.ends_with(&format!(".{e}")));
    let chars_ok = name
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-' | ' '));
    ext_ok && chars_ok
}

#[rustfmt::skip]
const BUNDLED_SOUND_LABELS: &[(&str, &str, &str)] = &[
    ("ringtone-classic.mp3", "Điện thoại văn phòng", "Office phone"),
    ("ringtone-old.mp3", "Điện thoại cổ điển", "Classic telephone"),
    ("ringtone-marimba.mp3", "Marimba", "Marimba"),
    ("ringtone-marimba-waiting.mp3", "Marimba chờ", "Marimba waiting"),
    ("ringtone-hold.mp3", "Chờ máy", "On hold"),
    ("ringtone-waiting.mp3", "Nhạc chờ", "Waiting tone"),
    ("ringtone-urgent.mp3", "Khẩn cấp", "Urgent"),
    ("ringtone-futuristic.mp3", "Tương lai", "Futuristic"),
    ("ringtone-spell.mp3", "Phép thuật", "Magic spell"),
    ("ringtone-toy.mp3", "Chuông vui nhộn", "Playful ring"),
    ("ringtone-vintage.mp3", "Cổ điển nhẹ", "Soft vintage"),
    ("noti-bells.mp3", "Chuông gió", "Wind chimes"),
    ("noti-bubble.mp3", "Bong bóng", "Bubble"),
    ("noti-chime.mp3", "Chuông thanh", "Clear chime"),
    ("noti-confirm.mp3", "Xác nhận", "Confirm"),
    ("noti-digital.mp3", "Kỹ thuật số", "Digital"),
    ("noti-doorbell.mp3", "Chuông cửa", "Doorbell"),
    ("noti-elevator.mp3", "Thang máy", "Elevator"),
    ("noti-flute.mp3", "Tiếng sáo", "Flute"),
    ("noti-interface.mp3", "Giao diện", "Interface"),
    ("noti-longpop.mp3", "Bật nhẹ", "Soft pop"),
    ("noti-magic.mp3", "Lung linh", "Sparkle"),
    ("noti-pop.mp3", "Pop ngắn", "Short pop"),
    ("noti-positive.mp3", "Tích cực", "Positive"),
    ("noti-scifi.mp3", "Khoa học viễn tưởng", "Sci-fi"),
    ("noti-default.wav", "Mặc định (Ding)", "Default (Ding)"),
];

/// Display label for bundled Mixkit sounds, localized via `lang`.
pub fn pretty_sound_name(file: &str, prefix: &str, lang: Lang) -> String {
    if let Some((_, vi, en)) = BUNDLED_SOUND_LABELS.iter().find(|(k, _, _)| *k == file) {
        return t(lang, vi, en).into();
    }
    Path::new(file.strip_prefix(prefix).unwrap_or(file))
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| file.to_string())
        .replace(['_', '-'], " ")
        .trim()
        .to_string()
}

/// List `prefix-*.{mp3,wav,ogg}` sorted by filename. Pure helper over directory entries.
pub fn list_by_prefix(entries: &[String], prefix: &str, lang: Lang) -> Vec<SoundItem> {
    let mut items: Vec<SoundItem> = entries
        .iter()
        .filter(|f| is_safe_sound_name(f) && f.starts_with(prefix))
        .map(|f| SoundItem {
            name: pretty_sound_name(f, prefix, lang),
            file: f.clone(),
        })
        .collect();
    items.sort_by(|a, b| a.file.cmp(&b.file));
    items
}

pub fn list_dir_names(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| e.file_name().into_string().ok())
                .collect()
        })
        .unwrap_or_default()
}

/// Resolve notification audio file: user setting -> any `noti-*` in dir -> placeholder -> `None`.
pub fn resolve_notification_sound(dir: &Path, cfg: &ShellSettings) -> Option<PathBuf> {
    let pick = |name: &str| -> Option<PathBuf> {
        let p = dir.join(name);
        p.is_file().then_some(p)
    };
    if let Some(p) = pick(&cfg.noti_sound) {
        return Some(p);
    }
    if let Some(item) = list_by_prefix(&list_dir_names(dir), "noti-", Lang::Vi)
        .into_iter()
        .find(|i| i.file != PLACEHOLDER_FILE)
    {
        return Some(dir.join(item.file));
    }
    pick(PLACEHOLDER_FILE)
}

/// Resolve selected ringtone file (or `ringtone-marimba.mp3` / first `ringtone-*` / placeholder).
pub fn resolve_ringtone_sound(dir: &Path, cfg: &ShellSettings) -> Option<PathBuf> {
    let pick = |name: &str| -> Option<PathBuf> {
        let p = dir.join(name);
        p.is_file().then_some(p)
    };
    if !cfg.ringtone.is_empty()
        && let Some(p) = pick(&cfg.ringtone)
    {
        return Some(p);
    }
    if let Some(p) = pick("ringtone-marimba.mp3") {
        return Some(p);
    }
    if let Some(item) = list_by_prefix(&list_dir_names(dir), "ringtone-", Lang::Vi)
        .into_iter()
        .next()
    {
        return Some(dir.join(item.file));
    }
    pick(PLACEHOLDER_FILE)
}

/// Synthesize a 44.1 kHz mono 16-bit two-note WAV (`E6 -> A6`, ~0.6 s) as a self-contained fallback.
pub fn placeholder_wav() -> Vec<u8> {
    const RATE: u32 = 44_100;
    fn pcm16(t: f32, freq: f32, gain: f32) -> i16 {
        let env = (t * 80.0).min(1.0) * (-t * 3.2).exp();
        let s = (t * freq * std::f32::consts::TAU).sin() * 0.82
            + (t * freq * 2.0 * std::f32::consts::TAU).sin() * 0.18;
        (s * env * gain * i16::MAX as f32).clamp(i16::MIN as f32, i16::MAX as f32) as i16
    }
    let mut samples: Vec<i16> = Vec::with_capacity((RATE as f32 * 0.6) as usize);
    for i in 0..(RATE as f32 * 0.6) as usize {
        let t = i as f32 / RATE as f32;
        let v = if t < 0.22 {
            pcm16(t, 1318.51, 0.55)
        } else {
            pcm16(t - 0.18, 880.0, 0.6)
        };
        samples.push(v);
    }
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + samples.len() * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&RATE.to_le_bytes());
    out.extend_from_slice(&(RATE * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

/// Read `za-setup.json` from `cfg_dir`; missing/corrupt returns an empty JSON object.
pub(crate) fn load_setup(cfg_dir: &Path) -> Value {
    fs::read_to_string(cfg_dir.join("za-setup.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .filter(|v: &Value| v.is_object())
        .unwrap_or_else(|| Value::Object(Default::default()))
}

/// Merge or remove a key in `za-setup.json` while preserving unrelated keys.
pub(crate) fn update_setup_key(cfg_dir: &Path, key: &str, value: Option<&str>) -> Value {
    if cfg_dir.as_os_str().is_empty() {
        return Value::Object(Default::default());
    }
    let mut cfg = load_setup(cfg_dir);
    if let Some(obj) = cfg.as_object_mut() {
        match value {
            Some(v) => obj.insert(key.to_string(), Value::String(v.to_string())),
            None => obj.remove(key),
        };
    }
    let path = cfg_dir.join("za-setup.json");
    let _ = fs::create_dir_all(cfg_dir);
    if let Ok(json) = serde_json::to_string_pretty(&cfg) {
        let _ = crate::process::write_atomic_private(&path, json.as_bytes());
    }
    cfg
}

/// Semantic audio role used when invoking system audio players (such as PipeWire `pw-play`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioRole {
    Notification,
    Ringtone,
    Media,
}

/// Ordered audio player binary candidates for WAV vs compressed media playback.
#[rustfmt::skip]
pub fn player_candidates(is_wav: bool) -> &'static [&'static str] {
    if is_wav {
        &["afplay", "pw-play", "paplay", "aplay", "gst-play-1.0", "ffplay", "mpv", "cvlc"]
    } else {
        &["afplay", "gst-play-1.0", "pw-play", "ffplay", "mpg123", "mpv", "cvlc"]
    }
}

/// Select the preferred CLI audio player for the given format and executable probe.
/// Simple local PCM players (`afplay`, `pw-play`, `paplay`, `aplay`) are prioritized ahead of
/// general multimedia players for WAV playback.
pub fn choose_player<P>(has: P, is_wav: bool) -> Option<&'static str>
where
    P: Fn(&str) -> bool,
{
    player_candidates(is_wav).iter().copied().find(|c| has(c))
}

/// CLI arguments matching the player binary returned by [`choose_player`], attaching semantic
/// PipeWire media roles when `player == "pw-play"`.
pub fn player_args_with_role(player: &str, file: &Path, role: AudioRole) -> Vec<String> {
    let path = file.display().to_string();
    match player {
        "gst-play-1.0" => vec![
            "--quiet".into(),
            "--no-interactive".into(),
            "--".into(),
            path,
        ],
        "pw-play" => {
            let role_flag = match role {
                AudioRole::Notification => "--media-role=Notification",
                AudioRole::Ringtone => "--media-role=Phone",
                AudioRole::Media => "--media-role=Music",
            };
            vec![role_flag.into(), "--".into(), path]
        }
        "paplay" | "aplay" => vec!["--".into(), path],
        "ffplay" => vec![
            "-nodisp".into(),
            "-autoexit".into(),
            "-loglevel".into(),
            "quiet".into(),
            "-protocol_whitelist".into(),
            "file".into(),
            "-i".into(),
            path,
        ],
        "mpg123" => vec!["-q".into(), "--".into(), path],
        "mpv" => vec![
            "--no-video".into(),
            "--really-quiet".into(),
            "--no-config".into(),
            "--ytdl=no".into(),
            "--load-scripts=no".into(),
            "--".into(),
            path,
        ],
        "cvlc" => vec![
            "--play-and-exit".into(),
            "--quiet".into(),
            "--no-playlist-autostart".into(),
            "--no-auto-preparse".into(),
            "--".into(),
            path,
        ],
        _ => vec![path],
    }
}

/// CLI arguments matching the player binary returned by [`choose_player`].
/// Disables playlist expansion and remote network protocols and passes `--` before the path.
pub fn player_args(player: &str, file: &Path) -> Vec<String> {
    player_args_with_role(player, file, AudioRole::Notification)
}

#[cfg(any(not(target_os = "windows"), test))]
pub(crate) fn which_in_dirs<I>(dirs: I, name: &str, windows_exe: bool) -> bool
where
    I: IntoIterator<Item = PathBuf>,
{
    dirs.into_iter().any(|dir| {
        if dir.join(name).is_file() {
            return true;
        }
        if windows_exe && !name.to_ascii_lowercase().ends_with(".exe") {
            return dir.join(format!("{name}.exe")).is_file();
        }
        false
    })
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn which(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    which_in_dirs(
        std::env::split_paths(&path),
        name,
        cfg!(target_os = "windows"),
    )
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn spawn_player_with_role(file: &Path, role: AudioRole) -> Option<std::process::Child> {
    let is_wav = file
        .extension()
        .map(|e| e.eq_ignore_ascii_case("wav"))
        .unwrap_or(false);
    for player in player_candidates(is_wav)
        .iter()
        .copied()
        .filter(|c| which(c))
    {
        let mut cmd = std::process::Command::new(player);
        cmd.args(player_args_with_role(player, file, role))
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        if let Ok(child) = cmd.spawn() {
            return Some(child);
        }
    }
    None
}

#[cfg(target_os = "macos")]
pub(crate) fn spawn_player(file: &Path) -> Option<std::process::Child> {
    spawn_player_with_role(file, AudioRole::Media)
}

fn play_oneshot(file: &Path, state: &Arc<SoundPlaybackState>) {
    #[cfg(target_os = "linux")]
    linux::play_oneshot(file, state);
    #[cfg(target_os = "macos")]
    macos::play_oneshot(file, state);
    #[cfg(target_os = "windows")]
    windows::play_oneshot(file, state);
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    let _ = (file, state);
}

fn play_preview_impl(file: &Path, state: &Arc<SoundPlaybackState>) {
    #[cfg(target_os = "linux")]
    linux::play_preview(file, state);
    #[cfg(target_os = "macos")]
    macos::play_preview(file, state);
    #[cfg(target_os = "windows")]
    windows::play_preview(file, state);
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    let _ = (file, state);
}

fn start_ringtone_loop_impl(file: PathBuf, state: Arc<SoundPlaybackState>, generation: u64) {
    #[cfg(target_os = "linux")]
    linux::start_ringtone_loop(file, state, generation);
    #[cfg(target_os = "macos")]
    macos::start_ringtone_loop(file, state, generation);
    #[cfg(target_os = "windows")]
    windows::start_ringtone_loop(file, state, generation);
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    let _ = (file, state, generation);
}

/// Initialize `dir` with the synthesized placeholder WAV, bundled Mixkit tracks, and README.
pub fn prepare(dir: &Path) {
    if dir.as_os_str().is_empty() || fs::create_dir_all(dir).is_err() {
        return;
    }
    let ph = dir.join(PLACEHOLDER_FILE);
    if !ph.is_file() {
        let _ = fs::write(&ph, placeholder_wav());
    }
    for (name, bytes) in BUNDLED_SOUNDS {
        let p = dir.join(name);
        if !p.is_file() {
            let _ = fs::write(&p, bytes);
        }
    }
    let readme = dir.join("README.txt");
    if !readme.is_file() {
        let _ = fs::write(&readme, PLACEHOLDER_README);
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod role_tests {
    use super::*;

    #[test]
    fn pw_play_args_include_semantic_media_roles() {
        let p = Path::new("/tmp/ding.wav");
        assert_eq!(
            player_args_with_role("pw-play", p, AudioRole::Notification),
            vec!["--media-role=Notification", "--", "/tmp/ding.wav"]
        );
        assert_eq!(
            player_args_with_role("pw-play", p, AudioRole::Ringtone),
            vec!["--media-role=Phone", "--", "/tmp/ding.wav"]
        );
        assert_eq!(
            player_args_with_role("pw-play", p, AudioRole::Media),
            vec!["--media-role=Music", "--", "/tmp/ding.wav"]
        );
        assert_eq!(
            player_args("pw-play", p),
            vec!["--media-role=Notification", "--", "/tmp/ding.wav"]
        );
    }

    #[test]
    fn player_candidates_preserve_wav_and_compressed_priority() {
        let wav = player_candidates(true);
        assert_eq!(wav[0], "afplay");
        assert_eq!(wav[1], "pw-play");
        assert!(wav.contains(&"paplay"));
        assert!(wav.contains(&"aplay"));

        let mp3 = player_candidates(false);
        assert_eq!(mp3[0], "afplay");
        assert_eq!(mp3[1], "gst-play-1.0");
        assert_eq!(mp3[2], "pw-play");
        assert!(!mp3.contains(&"paplay"));
    }
}
