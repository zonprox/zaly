//! Headless API self-test runner (`--api-check` / `--api-watch [n]`) and
//! smoke self-test / headless window behavior helpers (`--self-test` / `--headless`).

use std::sync::Arc;
use std::time::Duration;

use zalo_domain::config::{ZaloCoreConfig, ZalyAppConfig};
use zalo_engine::ZaloEngine;
use zaly_platform::{PlatformDiskSpace, paths};

use crate::cli::{ApiCheckMode, CliOptions};

/// Whether the main window should be shown and focused on startup.
pub fn should_show_main_window(opts: &CliOptions) -> bool {
    !opts.is_headless_self_test()
}

/// Whether the main window should start maximized given saved window state.
pub fn should_maximize_main_window(saved_maximized: bool, opts: &CliOptions) -> bool {
    saved_maximized && !opts.is_headless_self_test()
}

/// Whether Windows GUI builds should redirect logs to `<data_dir>/app.log`.
#[cfg(any(target_os = "windows", test))]
pub fn should_redirect_windows_log(app_cfg: &ZalyAppConfig, opts: &CliOptions) -> bool {
    !app_cfg.stderr_log && !opts.is_headless_self_test()
}

/// Strip ANSI/VT escape sequences, C0/C1 control chars, and BiDi overrides for safe terminal output.
pub fn sanitize_terminal_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == 0x1b {
            // Skip ESC sequence (CSI `\x1b[...`, OSC `\x1b]...\x07|\x1b\\`, or 2-byte ESC).
            i += 1;
            if i < bytes.len() {
                match bytes[i] {
                    b'[' => {
                        i += 1;
                        while i < bytes.len() && !(0x40..=0x7e).contains(&bytes[i]) {
                            i += 1;
                        }
                        if i < bytes.len() {
                            i += 1;
                        }
                    }
                    b']' => {
                        i += 1;
                        while i < bytes.len() {
                            if bytes[i] == 0x07 {
                                i += 1;
                                break;
                            }
                            if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                                i += 2;
                                break;
                            }
                            i += 1;
                        }
                    }
                    _ => {
                        i += 1;
                    }
                }
            }
            continue;
        }
        let Some(ch) = raw[i..].chars().next() else {
            break;
        };
        i += ch.len_utf8();
        let cp = ch as u32;
        let is_bidi = matches!(
            ch,
            '\u{061C}'
                | '\u{200E}'
                | '\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
        );
        if matches!(ch, '\n' | '\r' | '\t') {
            out.push(' ');
        } else if cp < 0x20 || cp == 0x7f || (0x80..=0x9f).contains(&cp) || is_bidi {
            continue;
        } else {
            out.push(ch);
        }
    }
    out
}

fn sanitize_report_strings(val: &mut serde_json::Value) {
    match val {
        serde_json::Value::String(s) => {
            *s = sanitize_terminal_text(s);
        }
        serde_json::Value::Array(arr) => {
            for item in arr {
                sanitize_report_strings(item);
            }
        }
        serde_json::Value::Object(map) => {
            for (_, v) in map.iter_mut() {
                sanitize_report_strings(v);
            }
        }
        _ => {}
    }
}

/// Gate headless API checks so they cannot run when an App Lock passcode is active.
pub fn check_headless_api_allowed(has_app_lock_pin: bool) -> Result<(), &'static str> {
    if has_app_lock_pin {
        Err("refused: App Lock passcode is enabled for this account")
    } else {
        Ok(())
    }
}

/// Run checks across all read APIs (single-shot or periodic loop) without opening a GUI window.
pub fn run_headless_api_check(mode: ApiCheckMode, app_config: &ZalyAppConfig) -> i32 {
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(e) => {
            eprintln!("[api-check] tokio init failed: {e}");
            return 1;
        }
    };
    rt.block_on(async move {
        let data_dir = paths::shell_data_dir();
        let engine = match ZaloEngine::new(
            data_dir,
            Arc::new(PlatformDiskSpace),
            ZaloCoreConfig::from_env(),
            app_config.clone(),
        ) {
            Ok(e) => e,
            Err(e) => {
                eprintln!("[api-check] engine init failed: {e}");
                return 1;
            }
        };
        let mut round = 0u64;
        loop {
            round += 1;
            let _ = engine.session().session_status().await;
            if let Err(msg) = check_headless_api_allowed(engine.session().has_app_lock_pin()) {
                eprintln!("[api-check] {msg}");
                return 1;
            }
            let mut report: serde_json::Value = engine.diagnostics().probe_all_apis().await;
            if let Err(msg) = check_headless_api_allowed(engine.session().has_app_lock_pin()) {
                eprintln!("[api-check] {msg}");
                return 1;
            }
            sanitize_report_strings(&mut report);
            println!("=== Zaly Live API Health Check (round #{round}) ===");
            for c in report["checks"].as_array().into_iter().flatten() {
                let ok = c["ok"].as_bool() == Some(true);
                let tag = if ok { "OK  " } else { "FAIL" };
                let name = sanitize_terminal_text(c["name"].as_str().unwrap_or(""));
                let detail = sanitize_terminal_text(c["detail"].as_str().unwrap_or(""));
                println!(
                    "  [{tag}] {:26} {:>4}ms  {}",
                    name,
                    c["ms"].as_u64().unwrap_or(0),
                    detail,
                );
            }
            let ok = report["ok"].as_bool() == Some(true);
            println!(
                "SUMMARY: {}/{} passed (failed={})",
                report["passed"], report["total"], report["failed"]
            );
            println!("[API_CHECK_RESULT] {report}");
            match mode {
                ApiCheckMode::Single => return if ok { 0 } else { 1 },
                ApiCheckMode::Watch { interval_secs } => {
                    println!(
                        "--- waiting {interval_secs}s for next check pass (Ctrl+C to stop) ---"
                    );
                    tokio::time::sleep(Duration::from_secs(interval_secs)).await;
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    #[test]
    fn headless_self_test_hides_and_unmaximizes_window() {
        let env = BTreeMap::new();
        let normal = CliOptions::from_args_and_map(["zaly"], &env, None);
        assert!(should_show_main_window(&normal));
        assert!(should_maximize_main_window(true, &normal));
        assert!(should_redirect_windows_log(&normal.app_config, &normal));

        let headless =
            CliOptions::from_args_and_map(["zaly", "--self-test", "--headless"], &env, None);
        assert!(!should_show_main_window(&headless));
        assert!(!should_maximize_main_window(true, &headless));
        assert!(!should_redirect_windows_log(
            &headless.app_config,
            &headless
        ));
    }

    #[test]
    fn stderr_flag_disables_windows_log_redirect() {
        let mut env = BTreeMap::new();
        env.insert("ZALY_STDERR".into(), "1".into());
        let opts = CliOptions::from_args_and_map(["zaly"], &env, None);
        assert!(!should_redirect_windows_log(&opts.app_config, &opts));
    }

    #[test]
    fn sanitize_terminal_text_strips_ansi_c0_c1_and_bidi() {
        let raw = "Alice\x1b[31mEvil\x1b[0m\x1b]0;title\x07\u{0085}\u{202E}txt\nline2\x00";
        assert_eq!(sanitize_terminal_text(raw), "AliceEviltxt line2");

        let mut report = serde_json::json!({
            "checks": [{ "name": "own\x1b[2J_profile", "detail": "name=\x1b[33mBob\x07" }]
        });
        sanitize_report_strings(&mut report);
        assert_eq!(report["checks"][0]["name"], "own_profile");
        assert_eq!(report["checks"][0]["detail"], "name=Bob");
    }

    #[test]
    fn headless_api_check_refused_when_app_lock_pin_is_set() {
        assert!(check_headless_api_allowed(true).is_err());
        assert!(check_headless_api_allowed(false).is_ok());
    }
}
