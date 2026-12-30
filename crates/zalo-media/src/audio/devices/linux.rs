//! Linux audio backend: PulseAudio/PipeWire via `ffmpeg` + optional `libpipewire-module-echo-cancel` AEC.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::audio::FRAME_SAMPLES;

static EC_SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn render_ec_config(
    tag: &str,
    mic_target: &str,
    speaker_target: &str,
    noise_suppression: bool,
) -> String {
    let ns = if noise_suppression { "true" } else { "false" };
    format!(
        r#"context.properties = {{
    log.level = 0
    default.clock.rate = 48000
    default.clock.quantum = 256
    default.clock.min-quantum = 256
    default.clock.max-quantum = 256
}}
context.spa-libs = {{
    audio.convert.* = audioconvert/libspa-audioconvert
    support.*       = support/libspa-support
}}
context.modules = [
    {{ name = libpipewire-module-rt flags = [ ifexists nofail ] }}
    {{ name = libpipewire-module-protocol-native }}
    {{ name = libpipewire-module-client-node }}
    {{ name = libpipewire-module-adapter }}
    {{ name = libpipewire-module-echo-cancel
      args = {{
        library.name = aec/libspa-aec-webrtc
        aec.args = {{
            webrtc.gain_control = false
            webrtc.noise_suppression = {ns}
            webrtc.high_pass_filter = true
            webrtc.voice_detection = false
            webrtc.transient_suppression = false
            webrtc.delay_agnostic = false
            webrtc.extended_filter = true
        }}
        audio.rate = 16000
        audio.channels = 1
        audio.position = [ MONO ]
        capture.props  = {{ node.name = "{tag}.capture" node.passive = true node.force-quantum = 256 {mic_target} }}
        source.props   = {{ node.name = "{tag}_source" node.description = "Zaly call microphone (AEC)" node.force-quantum = 256 priority.session = 0 priority.driver = 0 }}
        sink.props     = {{ node.name = "{tag}_sink" node.description = "Zaly call speaker (AEC reference)" node.force-quantum = 256 priority.session = 0 priority.driver = 0 }}
        playback.props = {{ node.name = "{tag}.playback" node.passive = true node.force-quantum = 256 {speaker_target} }}
      }}
    }}
]
"#
    )
}

fn command_exists(name: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|dir| dir.join(name).is_file()))
        .unwrap_or(false)
}

fn pactl_device_names(kind: &str) -> Vec<String> {
    let Ok(out) = Command::new("pactl").args(["list", "short", kind]).output() else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            line.split('\t')
                .nth(1)
                .or_else(|| line.split_whitespace().nth(1))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
        .collect()
}

/// List physical PulseAudio/PipeWire sources or sinks (`kind` = `"sources"` | `"sinks"`),
/// filtering out virtual `.monitor`, `echo-cancel`, `null`, and `dummy` nodes.
pub(crate) fn pactl_list_devices(kind: &str) -> Vec<(String, String)> {
    let Ok(out) = Command::new("pactl").args(["list", kind]).output() else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut res = Vec::new();
    let mut cur_name = String::new();
    let mut cur_desc = String::new();
    let flush = |name: &mut String, desc: &mut String, out: &mut Vec<(String, String)>| {
        if !name.is_empty() {
            let low = name.to_ascii_lowercase();
            let is_virtual = low.contains(".monitor")
                || low.contains("echo-cancel")
                || low.contains("null")
                || low.contains("dummy");
            if !is_virtual {
                let label = if desc.is_empty() {
                    name.clone()
                } else {
                    desc.clone()
                };
                out.push((name.clone(), label));
            }
        }
        name.clear();
        desc.clear();
    };
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("Source #") || trimmed.starts_with("Sink #") {
            flush(&mut cur_name, &mut cur_desc, &mut res);
        } else if let Some(v) = trimmed.strip_prefix("Name:") {
            cur_name = v.trim().to_string();
        } else if let Some(v) = trimmed.strip_prefix("Description:") {
            cur_desc = v.trim().to_string();
        }
    }
    flush(&mut cur_name, &mut cur_desc, &mut res);
    res
}

pub(crate) fn ec_target(name: &str) -> String {
    let name = name.trim();
    if name.is_empty() || name == "default" {
        return String::new();
    }
    let clean: String = name
        .chars()
        .filter(|c| !c.is_control() && *c != '"' && *c != '\\')
        .collect();
    format!("target.object = \"{clean}\" node.dont-reconnect = true")
}

#[allow(unsafe_code)]
fn configure_child_pdeathsig(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: `pre_exec` runs between `fork` and `exec` in the child process;
    // `libc::prctl(PR_SET_PDEATHSIG, SIGTERM)` is async-signal-safe and ensures
    // the spawned PipeWire AEC child terminates if the parent process exits.
    unsafe {
        cmd.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
}

pub(crate) struct EchoCancel {
    pub(crate) source: String,
    pub(crate) sink: String,
    conf: PathBuf,
    conf_dir: Option<PathBuf>,
    child: Child,
}

fn random_hex_suffix() -> String {
    let mut bytes = [0u8; 16];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom")
        && f.read_exact(&mut bytes).is_ok()
    {
        return bytes.iter().map(|b| format!("{b:02x}")).collect();
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = EC_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    format!(
        "{:08x}{:016x}{:016x}",
        std::process::id(),
        seq,
        nanos as u64
    )
}

fn create_private_ec_conf(tag: &str, text: &str) -> Option<(PathBuf, Option<PathBuf>)> {
    use std::io::Write as _;
    use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};

    let (dir, owned_dir) = if let Some(xdg) = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        let sub = xdg.join(format!("zaly-ec-{}", std::process::id()));
        if std::fs::symlink_metadata(&sub).is_err() {
            std::fs::DirBuilder::new().mode(0o700).create(&sub).ok()?;
        }
        let meta = std::fs::symlink_metadata(&sub).ok()?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return None;
        }
        (sub, None)
    } else {
        let sub = std::env::temp_dir().join(format!("zaly-ec-dir-{}-{}", tag, random_hex_suffix()));
        std::fs::DirBuilder::new().mode(0o700).create(&sub).ok()?;
        (sub.clone(), Some(sub))
    };

    let conf = dir.join(format!("{tag}_{}.conf", random_hex_suffix()));
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&conf)
        .ok()?;
    if f.write_all(text.as_bytes()).is_err() {
        let _ = std::fs::remove_file(&conf);
        if let Some(ref d) = owned_dir {
            let _ = std::fs::remove_dir(d);
        }
        return None;
    }
    Some((conf, owned_dir))
}

impl EchoCancel {
    pub(crate) fn start(mic: &str, speaker: &str, noise_suppression: bool) -> Option<Self> {
        if !command_exists("pipewire") || !command_exists("pactl") {
            return None;
        }
        let tag = format!(
            "zaly_ec_{}_{}",
            std::process::id(),
            EC_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        );
        let source = format!("{tag}_source");
        let sink = format!("{tag}_sink");
        let text = render_ec_config(
            &tag,
            &ec_target(mic),
            &ec_target(speaker),
            noise_suppression,
        );
        let (conf, conf_dir) = create_private_ec_conf(&tag, &text)?;

        let mut cmd = Command::new("pipewire");
        cmd.arg("-c")
            .arg(&conf)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        configure_child_pdeathsig(&mut cmd);

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(_) => {
                let _ = std::fs::remove_file(&conf);
                if let Some(ref d) = conf_dir {
                    let _ = std::fs::remove_dir(d);
                }
                return None;
            }
        };

        let deadline = Instant::now() + Duration::from_secs(3);
        let mut ready = false;
        while Instant::now() < deadline {
            if child.try_wait().ok().flatten().is_some() {
                break;
            }
            if pactl_device_names("sources").iter().any(|n| n == &source)
                && pactl_device_names("sinks").iter().any(|n| n == &sink)
            {
                ready = true;
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        if !ready {
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_file(&conf);
            if let Some(ref d) = conf_dir {
                let _ = std::fs::remove_dir(d);
            }
            return None;
        }
        Some(Self {
            source,
            sink,
            conf,
            conf_dir,
            child,
        })
    }

    pub(crate) fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.conf);
        if let Some(ref d) = self.conf_dir {
            let _ = std::fs::remove_dir(d);
        }
    }
}

impl Drop for EchoCancel {
    fn drop(&mut self) {
        self.stop();
    }
}

fn spawn_pulse_capture(input: &str) -> Option<Child> {
    Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            // Reduce buffer size to minimize mic latency.
            "-fflags",
            "nobuffer",
            "-flags",
            "low_delay",
            "-thread_queue_size",
            "2048",
            "-probesize",
            "32",
            "-analyzeduration",
            "0",
            "-f",
            "pulse",
            // 480 @16k = 30 ms — enough buffering to prevent crackling during CPU video decoding spikes.
            "-fragment_size",
            "480",
            "-i",
            input,
            "-ar",
            "16000",
            "-ac",
            "1",
            "-flush_packets",
            "1",
            "-f",
            "s16le",
            "-",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}

fn spawn_pulse_playback_with_fragment(
    output: &str,
    fragment_size: &str,
) -> Option<(Child, ChildStdin)> {
    let mut child = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-fflags",
            "nobuffer",
            "-flags",
            "low_delay",
            "-thread_queue_size",
            "2048",
            "-probesize",
            "32",
            "-analyzeduration",
            "0",
            "-f",
            "s16le",
            "-ar",
            "16000",
            "-ac",
            "1",
            "-i",
            "-",
            "-flush_packets",
            "1",
            "-f",
            "pulse",
            "-fragment_size",
            fragment_size,
            output,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdin = child.stdin.take()?;
    Some((child, stdin))
}

pub(crate) enum PlatformCapture {
    Pulse {
        stdout: ChildStdout,
        child_slot: Arc<Mutex<Option<Child>>>,
        raw: Box<[u8; FRAME_SAMPLES * 2]>,
    },
    Cpal(super::CpalCapture),
}

impl PlatformCapture {
    pub(crate) fn open(dev: &str, child_slot: &Arc<Mutex<Option<Child>>>) -> Option<Self> {
        let pulse_child = spawn_pulse_capture(dev).or_else(|| {
            if dev != "default" {
                spawn_pulse_capture("default")
            } else {
                None
            }
        });
        if let Some(mut child) = pulse_child {
            if let Some(stdout) = child.stdout.take() {
                super::kill_and_reap(child_slot);
                *child_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(child);
                return Some(Self::Pulse {
                    stdout,
                    child_slot: child_slot.clone(),
                    raw: Box::new([0u8; FRAME_SAMPLES * 2]),
                });
            }
            let _ = child.kill();
            let _ = child.wait();
        }
        super::kill_and_reap(child_slot);
        super::CpalCapture::open(dev).map(Self::Cpal)
    }

    pub(crate) fn recv_pcm_frame(
        &mut self,
        stop: &AtomicBool,
        reload: &AtomicBool,
    ) -> Option<Vec<i16>> {
        match self {
            Self::Pulse { stdout, raw, .. } => {
                if stop.load(Ordering::Relaxed) || reload.load(Ordering::Relaxed) {
                    return None;
                }
                if stdout.read_exact(raw.as_mut_slice()).is_err() {
                    return None;
                }
                let pcm: Vec<i16> = raw
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .copied()
                    .map(i16::from_le_bytes)
                    .collect();
                Some(pcm)
            }
            Self::Cpal(cap) => cap.recv_frame(stop, reload),
        }
    }
}

impl Drop for PlatformCapture {
    fn drop(&mut self) {
        if let Self::Pulse { child_slot, .. } = self {
            super::kill_and_reap(child_slot);
        }
    }
}

pub(crate) enum PlatformPlayback {
    Pulse {
        stdin: Option<ChildStdin>,
        child_slot: Arc<Mutex<Option<Child>>>,
    },
    Cpal(super::CpalPlayback),
}

impl PlatformPlayback {
    pub(crate) fn open(
        dev: &str,
        group_mode: bool,
        child_slot: &Arc<Mutex<Option<Child>>>,
    ) -> Option<Self> {
        super::kill_and_reap(child_slot);
        // Group playback uses `-fragment_size 1280` (40 ms @ 16 kHz mono s16le) so PipeWire
        // does not underrun on 1-2 ms scheduler jitter; 1-on-1 uses 320 for minimum latency.
        let frag = if group_mode { "1280" } else { "320" };
        if let Some((child, stdin)) = spawn_pulse_playback_with_fragment(dev, frag).or_else(|| {
            if dev != "default" {
                spawn_pulse_playback_with_fragment("default", frag)
            } else {
                None
            }
        }) {
            *child_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(child);
            return Some(Self::Pulse {
                stdin: Some(stdin),
                child_slot: child_slot.clone(),
            });
        }
        super::CpalPlayback::open(dev).map(Self::Cpal)
    }

    pub(crate) fn write_pcm_16k(&mut self, pcm: &[i16]) -> bool {
        match self {
            Self::Pulse { stdin, .. } => {
                let Some(stdin) = stdin.as_mut() else {
                    return false;
                };
                let mut bytes = Vec::with_capacity(pcm.len() * 2);
                for &s in pcm {
                    bytes.extend_from_slice(&s.to_le_bytes());
                }
                if stdin.write_all(&bytes).is_err() {
                    return false;
                }
                let _ = stdin.flush();
                true
            }
            Self::Cpal(pb) => pb.write_pcm_16k(pcm),
        }
    }

    pub(crate) fn write_silence_frame(&mut self) -> bool {
        match self {
            Self::Pulse { stdin, .. } => {
                let Some(stdin) = stdin.as_mut() else {
                    return false;
                };
                let bytes = [0u8; FRAME_SAMPLES * 2];
                if stdin.write_all(&bytes).is_err() {
                    return false;
                }
                let _ = stdin.flush();
                true
            }
            Self::Cpal(pb) => pb.is_alive(),
        }
    }

    /// Close stdin (for PulseAudio) or drain the audio ring buffer before teardown so short chimes
    /// and playback tails are never cut off abruptly.
    pub(crate) fn finish_and_drain(mut self, max_wait: Duration) {
        match &mut self {
            Self::Pulse { stdin, child_slot } => {
                drop(stdin.take());
                let deadline = Instant::now() + max_wait;
                while Instant::now() < deadline {
                    let done = child_slot
                        .lock()
                        .ok()
                        .and_then(|mut g| {
                            if let Some(c) = g.as_mut() {
                                c.try_wait().ok().flatten().map(|_| {
                                    g.take();
                                    true
                                })
                            } else {
                                Some(true)
                            }
                        })
                        .unwrap_or(true);
                    if done {
                        break;
                    }
                    thread::sleep(Duration::from_millis(15));
                }
            }
            Self::Cpal(pb) => {
                pb.wait_drain(max_wait);
            }
        }
    }
}

impl Drop for PlatformPlayback {
    fn drop(&mut self) {
        if let Self::Pulse { child_slot, .. } = self {
            super::kill_and_reap(child_slot);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn echo_cancel_target_is_optional_for_default() {
        assert_eq!(ec_target("default"), "");
        assert_eq!(ec_target("  "), "");
        assert!(ec_target("easyeffects_source").contains("target.object = \"easyeffects_source\""));
        assert_eq!(ec_target("bad\"name").matches('"').count(), 2);
    }

    #[test]
    fn ec_config_single_pass_does_not_reexpand_placeholders() {
        let rendered = render_ec_config(
            "zaly_ec_1_0",
            &ec_target("mic_@SPEAKER@_@TAG@"),
            &ec_target("spk_\"bad"),
            true,
        );
        assert!(rendered.contains("target.object = \"mic_@SPEAKER@_@TAG@\""));
        assert!(rendered.contains("target.object = \"spk_bad\""));
        assert_eq!(
            rendered.matches("target.object = \"spk_bad\"").count(),
            1,
            "speaker placeholder must not be expanded inside mic target"
        );
    }

    #[test]
    fn create_private_ec_conf_sets_private_mode_and_random_name() {
        use std::os::unix::fs::PermissionsExt as _;
        let (conf, owned_dir) = create_private_ec_conf("test_tag", "context.properties = {}")
            .expect("private conf created");
        let mode = std::fs::metadata(&conf).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let fname = conf.file_name().unwrap().to_string_lossy();
        assert!(fname.starts_with("test_tag_"));
        assert!(fname.len() > "test_tag_.conf".len() + 16);
        let _ = std::fs::remove_file(&conf);
        if let Some(d) = owned_dir {
            let _ = std::fs::remove_dir(d);
        }
    }

    #[test]
    #[ignore = "requires live PipeWire/PulseAudio (run: cargo test -p zalo-media echo_cancel_graph -- --ignored)"]
    fn echo_cancel_graph_starts_and_stops() {
        let ec = EchoCancel::start("default", "default", false).expect("PipeWire AEC graph");
        assert!(
            pactl_device_names("sources")
                .iter()
                .any(|n| n == &ec.source)
        );
        assert!(pactl_device_names("sinks").iter().any(|n| n == &ec.sink));
        let source = ec.source.clone();
        drop(ec);
        let mut gone = false;
        for _ in 0..40 {
            if !pactl_device_names("sources").iter().any(|n| n == &source) {
                gone = true;
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        assert!(gone, "AEC node must disappear after engine shutdown");
    }
}
