use super::*;

fn temp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "zaly-shell-snd-{tag}-{}",
        crate::process::random_hex_128().unwrap()
    ));
    fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn safe_name_rules() {
    assert!(is_safe_sound_name("noti-a.mp3"));
    assert!(is_safe_sound_name("ringtone my song.wav"));
    assert!(is_safe_sound_name("x.ogg"));
    assert!(!is_safe_sound_name("sub/dir/x.mp3"));
    assert!(!is_safe_sound_name("/abs/x.mp3"));
    assert!(!is_safe_sound_name("hidden.mp3x"));
    assert!(!is_safe_sound_name(".mp3"));
    assert!(!is_safe_sound_name("evil;rm.mp3"));
    assert!(!is_safe_sound_name("script.sh"));
    assert!(!is_safe_sound_name(""));
}

#[test]
fn list_by_prefix_filters_and_renames() {
    let entries = vec![
        "noti-doorbell_chime.mp3".to_string(),
        "noti-x_soft_tone.wav".to_string(),
        "ringtone-zalo.mp3".to_string(),
        "noti-bad;name.mp3".to_string(),
        "README.txt".to_string(),
        "noti.ogg".to_string(),
    ];
    let got = list_by_prefix(&entries, "noti-", Lang::En);
    assert_eq!(got.len(), 2, "only safe files matching prefix: {got:?}");
    assert_eq!(got[0].file, "noti-doorbell_chime.mp3");
    assert_eq!(got[0].name, "doorbell chime");
    assert_eq!(got[1].name, "x soft tone", "underscore -> space");

    assert_eq!(
        pretty_sound_name("ringtone-classic.mp3", "ringtone-", Lang::Vi),
        "Điện thoại văn phòng"
    );
    assert_eq!(
        pretty_sound_name("ringtone-classic.mp3", "ringtone-", Lang::En),
        "Office phone"
    );
    assert_eq!(
        pretty_sound_name("noti-default.wav", "noti-", Lang::En),
        "Default (Ding)"
    );
}

#[test]
fn placeholder_wav_is_valid_riff() {
    let wav = placeholder_wav();
    assert_eq!(&wav[0..4], b"RIFF");
    assert_eq!(&wav[8..12], b"WAVE");
    assert_eq!(&wav[12..16], b"fmt ");
    let riff_len = u32::from_le_bytes(wav[4..8].try_into().unwrap()) as usize;
    assert_eq!(riff_len + 8, wav.len());
    let fmt_len = u32::from_le_bytes(wav[16..20].try_into().unwrap());
    assert_eq!(fmt_len, 16);
    let channels = u16::from_le_bytes(wav[22..24].try_into().unwrap());
    let rate = u32::from_le_bytes(wav[24..28].try_into().unwrap());
    let bits = u16::from_le_bytes(wav[34..36].try_into().unwrap());
    assert_eq!((channels, rate, bits), (1, 44100, 16));
    assert_eq!(&wav[36..40], b"data");
    let data_len = u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize;
    assert_eq!(44 + data_len, wav.len());
    let dur_ms = data_len as f64 / (rate as f64 * 2.0) * 1000.0;
    assert!((350.0..1000.0).contains(&dur_ms), "dur={dur_ms}");
}

#[test]
fn placeholder_has_audio_energy() {
    let wav = placeholder_wav();
    let samples: Vec<i16> = wav[44..]
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(i16::from_le_bytes)
        .collect();
    let peak = samples.iter().map(|s| s.unsigned_abs()).max().unwrap();
    assert!(peak > 4000, "placeholder silent? peak={peak}");
}

#[test]
fn prepare_creates_dir_placeholder_readme() {
    let dir = temp_dir("prep");
    prepare(&dir);
    assert!(dir.join(PLACEHOLDER_FILE).is_file());
    assert!(dir.join("README.txt").is_file());
    fs::write(dir.join(PLACEHOLDER_FILE), b"custom").unwrap();
    prepare(&dir);
    assert_eq!(fs::read(dir.join(PLACEHOLDER_FILE)).unwrap(), b"custom");
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn resolve_notification_prefers_setting_then_user_files_then_default() {
    let dir = temp_dir("res");
    let mut cfg = ShellSettings::default();
    assert_eq!(resolve_notification_sound(&dir, &cfg), None);
    prepare(&dir);
    assert_eq!(
        resolve_notification_sound(&dir, &cfg),
        Some(dir.join("noti-bells.mp3"))
    );
    fs::write(dir.join("noti-aaa.mp3"), b"x").unwrap();
    assert_eq!(
        resolve_notification_sound(&dir, &cfg),
        Some(dir.join("noti-aaa.mp3"))
    );
    cfg.noti_sound = "noti-custom.mp3".into();
    fs::write(dir.join("noti-custom.mp3"), b"x").unwrap();
    assert_eq!(
        resolve_notification_sound(&dir, &cfg),
        Some(dir.join("noti-custom.mp3"))
    );
    cfg.noti_sound = "gone.mp3".into();
    assert_eq!(
        resolve_notification_sound(&dir, &cfg),
        Some(dir.join("noti-aaa.mp3"))
    );
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn za_setup_update_merges_and_removes() {
    let dir = temp_dir("setup");
    fs::write(
        dir.join("za-setup.json"),
        r#"{"ringtone":"old.mp3","quickReply":{"enabled":true,"items":["ok"]}}"#,
    )
    .unwrap();
    update_setup_key(&dir, "ringtone", Some("new.mp3"));
    let cfg = load_setup(&dir);
    assert_eq!(cfg["ringtone"], "new.mp3");
    assert!(cfg["quickReply"].is_object());
    update_setup_key(&dir, "ringtone", None);
    assert!(load_setup(&dir).get("ringtone").is_none());
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn set_ringtone_validates() {
    let dir = temp_dir("ringval");
    let svc = SoundService::new(dir.join("sounds"), dir.join("cfg"));
    assert!(is_safe_sound_name("ringtone-a.mp3"));
    assert!(svc.set_ringtone("../evil.mp3").is_err());
    assert!(svc.set_ringtone("ringtone-a.wav").is_err());
    assert!(svc.set_ringtone("ringtone-missing.mp3").is_err());
    assert!(svc.set_ringtone("").is_ok());
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn choose_player_prefers_simple_pcm_for_wav() {
    assert_eq!(choose_player(|n| n == "aplay", true), Some("aplay"));
    assert_eq!(
        choose_player(|n| n == "gst-play-1.0" || n == "pw-play", true),
        Some("pw-play")
    );
    assert_eq!(
        choose_player(|n| n == "gst-play-1.0" || n == "paplay", true),
        Some("paplay")
    );
    assert_eq!(
        choose_player(|n| n == "gst-play-1.0" || n == "paplay", false),
        Some("gst-play-1.0")
    );
    assert_eq!(choose_player(|n| n == "paplay", false), None);
    assert_eq!(choose_player(|_| false, true), None);
}

#[test]
fn player_args_disables_playlists_and_network_protocols() {
    let p = Path::new("/x/noti.wav");
    assert_eq!(
        player_args("paplay", p),
        vec!["--".to_string(), "/x/noti.wav".to_string()]
    );
    let ff = player_args("ffplay", p);
    assert!(ff.contains(&"-protocol_whitelist".to_string()));
    assert!(ff.contains(&"file".to_string()));
    assert!(ff.contains(&"-i".to_string()));
    assert_eq!(*ff.last().unwrap(), "/x/noti.wav");

    let g = player_args("gst-play-1.0", p);
    assert_eq!(g[0], "--quiet");
    assert!(g.contains(&"--no-interactive".to_string()));
    assert!(g.contains(&"--".to_string()));

    let m = player_args("mpv", p);
    assert!(m.contains(&"--ytdl=no".to_string()));
    assert!(m.contains(&"--load-scripts=no".to_string()));
    assert!(m.contains(&"--".to_string()));

    let v = player_args("cvlc", p);
    assert!(v.contains(&"--no-playlist-autostart".to_string()));
    assert!(v.contains(&"--".to_string()));
}

#[test]
fn local_audio_validation_rejects_playlists_and_relative_or_uri_paths() {
    let dir = temp_dir("audio-val");
    let m3u = dir.join("evil.m4a");
    fs::write(&m3u, b"#EXTM3U\nhttps://evil.example/leak\n").unwrap();
    assert!(!is_valid_local_audio_file(&m3u));

    let mpd = dir.join("dash.m4a");
    fs::write(&mpd, b"<?xml version=\"1.0\"?><MPD></MPD>").unwrap();
    assert!(!is_valid_local_audio_file(&mpd));

    let wav = dir.join("ok.wav");
    fs::write(&wav, placeholder_wav()).unwrap();
    assert!(is_valid_local_audio_file(&wav));

    assert!(!is_valid_local_audio_file(Path::new("relative.wav")));
    assert!(!is_valid_local_audio_file(Path::new(
        "https://evil.example/a.wav"
    )));
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn ring_gen_prevents_stop_start_aba_race() {
    let st = SoundPlaybackState::new();
    let gen1 = st.ring_gen.fetch_add(1, Ordering::SeqCst) + 1;
    st.ring_active.store(true, Ordering::SeqCst);
    assert!(ring_should_continue(&st, gen1));

    // Simulate stop_ringtone_loop followed quickly by start_ringtone_loop.
    st.ring_gen.fetch_add(1, Ordering::SeqCst);
    st.ring_active.store(false, Ordering::SeqCst);
    let gen2 = st.ring_gen.fetch_add(1, Ordering::SeqCst) + 1;
    st.ring_active.store(true, Ordering::SeqCst);

    // Old thread with gen1 must terminate even though ring_active is true again!
    assert!(!ring_should_continue(&st, gen1));
    assert!(ring_should_continue(&st, gen2));
}

#[test]
fn resolve_notification_sound_prefers_setting_then_custom_then_placeholder() {
    let dir = temp_dir("resolve");
    assert!(resolve_notification_sound(&dir, &ShellSettings::default()).is_none());
    fs::write(dir.join(PLACEHOLDER_FILE), b"x").unwrap();
    let ph = resolve_notification_sound(&dir, &ShellSettings::default()).unwrap();
    assert_eq!(ph, dir.join(PLACEHOLDER_FILE));
    fs::write(dir.join("noti-pop.mp3"), b"x").unwrap();
    let custom = resolve_notification_sound(&dir, &ShellSettings::default()).unwrap();
    assert_eq!(custom, dir.join("noti-pop.mp3"));
    let cfg = ShellSettings {
        noti_sound: "noti-chime.ogg".into(),
        ..Default::default()
    };
    fs::write(dir.join("noti-chime.ogg"), b"x").unwrap();
    let picked = resolve_notification_sound(&dir, &cfg).unwrap();
    assert_eq!(picked, dir.join("noti-chime.ogg"));
    let cfg_missing = ShellSettings {
        noti_sound: "noti-404.mp3".into(),
        ..Default::default()
    };
    let fb = resolve_notification_sound(&dir, &cfg_missing).unwrap();
    assert_eq!(fb, dir.join("noti-chime.ogg"));
    fs::write(dir.join("noti-evil.sh"), b"x").unwrap();
    let still = resolve_notification_sound(&dir, &ShellSettings::default()).unwrap();
    assert_eq!(still, dir.join("noti-chime.ogg"));
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn which_in_dirs_supports_windows_exe_suffix() {
    let dir = temp_dir("which");
    fs::write(dir.join("ffplay.exe"), b"mz").unwrap();
    assert!(which_in_dirs(vec![dir.clone()], "ffplay", true));
    assert!(!which_in_dirs(vec![dir.clone()], "ffplay", false));
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn unresolved_sound_service_disables_disk_writes_and_rejects_relative_config() {
    let svc = SoundService::new(PathBuf::new(), PathBuf::new());
    assert!(svc.sounds_dir_path().is_none());
    assert!(svc.call_engine_config_dir().is_none());
    svc.prepare();
    assert!(svc.set_ringtone("").is_err());
    assert!(svc.set_ringtone("ringtone-a.mp3").is_err());
    assert!(svc.list_sounds("noti-", Lang::En).is_empty());
    assert!(resolve_sounds_dir(Some(PathBuf::from("relative/sounds"))).is_err());
    assert!(resolve_call_engine_config_dir(Some(PathBuf::from("relative/cfg"))).is_err());
    assert!(
        resolve_call_engine_config_dir_from(None, Some(PathBuf::from(".config")), None).is_err()
    );
    assert!(resolve_call_engine_config_dir_from(None, None, Some(PathBuf::from("rel"))).is_err());
}

#[test]
fn start_ringtone_loop_is_idempotent_and_stops_cleanly() {
    let dir = temp_dir("ring-idem");
    let sounds_dir = dir.join("sounds");
    let cfg_dir = dir.join("cfg");
    fs::create_dir_all(&sounds_dir).unwrap();
    fs::create_dir_all(&cfg_dir).unwrap();

    // Write a valid silent RIFF WAV (44-byte header + 4 zeroed sample bytes).
    let mut silent_wav = placeholder_wav();
    silent_wav[44..].fill(0);
    fs::write(sounds_dir.join("ringtone-silent.wav"), &silent_wav).unwrap();

    let svc = SoundService::new(sounds_dir, cfg_dir);
    let muted = ShellSettings {
        sound: false,
        ringtone: "ringtone-silent.wav".into(),
        ..Default::default()
    };
    svc.start_ringtone_loop(&muted);
    assert!(!svc.playback.ring_active.load(Ordering::SeqCst));
    assert_eq!(svc.playback.ring_gen.load(Ordering::SeqCst), 0);

    let cfg = ShellSettings {
        sound: true,
        ringtone: "ringtone-silent.wav".into(),
        ..Default::default()
    };
    svc.start_ringtone_loop(&cfg);
    assert!(svc.playback.ring_active.load(Ordering::SeqCst));
    assert_eq!(svc.playback.ring_gen.load(Ordering::SeqCst), 1);

    // Second start while active must be a no-op (single ringtone only).
    svc.start_ringtone_loop(&cfg);
    assert!(svc.playback.ring_active.load(Ordering::SeqCst));
    assert_eq!(svc.playback.ring_gen.load(Ordering::SeqCst), 1);

    // Stopping resets ring_active and increments ring_gen to terminate the active loop.
    svc.stop_ringtone_loop();
    assert!(!svc.playback.ring_active.load(Ordering::SeqCst));
    assert_eq!(svc.playback.ring_gen.load(Ordering::SeqCst), 2);

    // Starting again after stop starts a fresh generation.
    svc.start_ringtone_loop(&cfg);
    assert!(svc.playback.ring_active.load(Ordering::SeqCst));
    assert_eq!(svc.playback.ring_gen.load(Ordering::SeqCst), 3);
    svc.stop_ringtone_loop();
    assert!(!svc.playback.ring_active.load(Ordering::SeqCst));

    fs::remove_dir_all(&dir).ok();
}
