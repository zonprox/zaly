//! Unit tests for `process.rs` crash logging, symlink safety, private temp files, and Vulkan ICD selection.

use super::{
    format_log_timestamp_at, format_module_location, format_windows_exception_message,
    log_timestamp_now, sanitize_crash_field, windows_exception_name,
};

#[test]
fn log_timestamp_formats_utc_instant_in_plus_seven() {
    let dt = time::OffsetDateTime::from_unix_timestamp_nanos(
        time::macros::datetime!(2026-12-20 04:16:37.088 UTC).unix_timestamp_nanos(),
    )
    .unwrap();
    assert_eq!(format_log_timestamp_at(dt), "2026-12-20T11:16:37.088+07:00");

    let rollover = time::macros::datetime!(2026-12-20 18:30:00.123 UTC);
    assert_eq!(
        format_log_timestamp_at(rollover),
        "2026-12-21T01:30:00.123+07:00"
    );

    assert!(log_timestamp_now().ends_with("+07:00"));
}

#[test]
fn windows_exception_formatter_maps_codes_and_strips_user_paths() {
    assert_eq!(
        windows_exception_name(0xC000_0005),
        "EXCEPTION_ACCESS_VIOLATION"
    );
    assert_eq!(
        windows_exception_name(0xC000_00FD),
        "EXCEPTION_STACK_OVERFLOW"
    );
    assert_eq!(
        windows_exception_name(0xC000_0374),
        "STATUS_HEAP_CORRUPTION"
    );
    assert_eq!(windows_exception_name(0x1234_5678), "EXCEPTION_UNKNOWN");

    let loc = format_module_location(
        r"C:\Users\secret-name\AppData\Local\Zaly\zaly.exe",
        0x7FF6_1000_0000,
        0x7FF6_1000_12AB,
    );
    assert_eq!(loc, "zaly.exe+0x12AB");
    assert!(!loc.contains("secret-name"));

    let msg = format_windows_exception_message(
        0xC000_0005,
        0x7FF6_1000_12AB,
        Some(&loc),
        Some((0, 0x0000_0000_0000_0018)),
    );
    assert!(msg.contains("EXCEPTION_ACCESS_VIOLATION"));
    assert!(msg.contains("0xC0000005"));
    assert!(msg.contains("[zaly.exe+0x12AB]"));
    assert!(msg.contains("(read @ 0x0000000000000018)"));
}

#[test]
fn sanitize_crash_field_truncates_on_utf8_boundary_and_strips_control_chars() {
    let raw = "hello\x1b[31m\0\r\n\tđây là lỗi";
    let clean = sanitize_crash_field(raw, 1024);
    assert!(!clean.contains('\x1b'));
    assert!(!clean.contains('\0'));
    assert!(!clean.contains('\r'));
    assert!(clean.contains('\n'));
    assert!(clean.contains('\t'));
    assert!(clean.contains("đây là lỗi"));

    let truncated = sanitize_crash_field("đây là nội dung dài", 7);
    assert!(truncated.ends_with("…<truncated>"));
}

#[cfg(unix)]
mod unix_tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::super::{
        create_private_temp_dir, create_private_temp_file, format_crash_report,
        rotate_log_if_oversized, select_vulkan_icd_files_in, verify_private_dir,
        write_crash_report_to_dir,
    };

    #[test]
    fn crash_report_writes_both_crash_and_app_logs_with_0600_mode_and_refuses_symlinks() {
        let dir = create_private_temp_dir("zaly-crash-log-test").unwrap();
        let report = format_crash_report(
            "2026-12-19T19:00:00.000+07:00",
            "1.0.0",
            4242,
            "main",
            "src/example.rs:12:3",
            "simulated crash",
            "0: example::boom",
        );
        assert!(report.contains("ZALY CRASH REPORT"));
        assert!(report.contains("timestamp     : 2026-12-19T19:00:00.000+07:00"));
        assert!(report.contains("v1.0.0"));
        assert!(report.contains("src/example.rs:12:3"));
        assert!(report.contains("simulated crash"));
        assert!(report.contains("0: example::boom"));

        write_crash_report_to_dir(&dir, &report);

        let crash_path = crate::paths::crash_log_path(&dir);
        let app_path = crate::paths::app_log_path(&dir);
        assert_eq!(std::fs::read_to_string(&crash_path).unwrap(), report);
        assert_eq!(std::fs::read_to_string(&app_path).unwrap(), report);
        assert_eq!(
            std::fs::symlink_metadata(&crash_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::symlink_metadata(&app_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );

        // Symlinked crash.log must never be followed or overwritten.
        let victim = dir.join("victim.txt");
        std::fs::write(&victim, "untouched").unwrap();
        std::fs::remove_file(&crash_path).unwrap();
        std::os::unix::fs::symlink(&victim, &crash_path).unwrap();
        write_crash_report_to_dir(&dir, "injected");
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "untouched");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rotate_log_moves_oversized_file_to_old_and_keeps_small_file() {
        let dir = std::env::temp_dir().join(format!(
            "zaly-log-rot-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let log_path = dir.join("app.log");
        let old_path = dir.join("app.log.old");

        std::fs::write(&log_path, b"small").unwrap();
        rotate_log_if_oversized(&log_path, 16);
        assert!(log_path.exists());
        assert!(!old_path.exists());

        std::fs::write(&log_path, vec![b'x'; 32]).unwrap();
        rotate_log_if_oversized(&log_path, 16);
        assert!(!log_path.exists());
        assert!(old_path.exists());
        assert_eq!(std::fs::metadata(&old_path).unwrap().len(), 32);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn private_temp_dir_and_file_enforce_0700_0600_and_unique_names() {
        let dir = create_private_temp_dir("zaly-test-dir").unwrap();
        let dir_mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);

        let (p1, _f1) = create_private_temp_file("zaly-paste", "png").unwrap();
        let (p2, _f2) = create_private_temp_file("zaly-paste", "png").unwrap();
        assert_ne!(p1, p2);
        assert_eq!(p1.extension().and_then(|e| e.to_str()), Some("png"));
        let f_mode = std::fs::metadata(&p1).unwrap().permissions().mode() & 0o777;
        assert_eq!(f_mode, 0o600);
        let parent_mode = std::fs::metadata(p1.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(parent_mode, 0o700);

        let _ = std::fs::remove_file(&p1);
        let _ = std::fs::remove_file(&p2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn vulkan_icd_selector_switches_between_hardware_and_lavapipe() {
        let dir = create_private_temp_dir("zaly-vk-test").unwrap();
        std::fs::write(dir.join("intel_icd.x86_64.json"), "{}").unwrap();
        std::fs::write(dir.join("lvp_icd.x86_64.json"), "{}").unwrap();

        let hw = select_vulkan_icd_files_in(&[dir.as_path()], Some("0x8086"), false);
        assert_eq!(hw.len(), 1);
        assert!(hw[0].ends_with("intel_icd.x86_64.json"));

        let lvp = select_vulkan_icd_files_in(&[dir.as_path()], Some("0x8086"), true);
        assert_eq!(lvp.len(), 1);
        assert!(lvp[0].ends_with("lvp_icd.x86_64.json"));

        let _ = std::fs::remove_file(dir.join("lvp_icd.x86_64.json"));
        let missing = select_vulkan_icd_files_in(&[dir.as_path()], None, true);
        assert!(missing.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn verify_private_dir_rejects_symlink_and_temp_file_strips_traversal() {
        let target = create_private_temp_dir("zaly-symlink-target").unwrap();
        let parent = create_private_temp_dir("zaly-symlink-parent").unwrap();
        let link = parent.join("alias");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let err = verify_private_dir(&link).unwrap_err();
        assert!(err.contains("symlink"), "expected symlink error, got {err}");

        let (tmp_path, _file) = create_private_temp_file("../evil", "../png").unwrap();
        let fname = tmp_path.file_name().unwrap().to_str().unwrap();
        assert!(!fname.contains(".."));
        assert!(!fname.contains('/'));
        assert!(fname.starts_with("evil-"));
        assert!(fname.ends_with(".png"));
        let f_mode = std::fs::metadata(&tmp_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(f_mode, 0o600);
        let p_mode = std::fs::metadata(tmp_path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(p_mode, 0o700);

        let _ = std::fs::remove_file(&tmp_path);
        let _ = std::fs::remove_dir_all(&parent);
        let _ = std::fs::remove_dir_all(&target);
    }
}
