fn main() {
    println!("cargo:rerun-if-changed=../../packaging/windows/zaly.rc");
    println!("cargo:rerun-if-changed=../../assets/branding/zaly.ico");
    println!("cargo:rerun-if-env-changed=CARGO_PKG_VERSION");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let out_dir = std::env::var("OUT_DIR").expect("OUT_DIR must be set by Cargo");
        let pkg_ver = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.2.0".to_string());
        let (major, minor, patch, ver_str) = parse_windows_version(&pkg_ver);

        let version_header = std::path::Path::new(&out_dir).join("zaly_version.h");
        let header_contents = format!(
            "#ifndef ZALY_VER_MAJOR\n\
             #define ZALY_VER_MAJOR {major}\n\
             #endif\n\
             #ifndef ZALY_VER_MINOR\n\
             #define ZALY_VER_MINOR {minor}\n\
             #endif\n\
             #ifndef ZALY_VER_PATCH\n\
             #define ZALY_VER_PATCH {patch}\n\
             #endif\n\
             #ifndef ZALY_VER_STR\n\
             #define ZALY_VER_STR \"{ver_str}\"\n\
             #endif\n"
        );
        std::fs::write(&version_header, header_contents)
            .expect("failed to write OUT_DIR/zaly_version.h");

        let macros = [
            format!("ZALY_VER_MAJOR={major}"),
            format!("ZALY_VER_MINOR={minor}"),
            format!("ZALY_VER_PATCH={patch}"),
        ];
        let include_dirs = [out_dir.as_str()];
        embed_resource::compile(
            "../../packaging/windows/zaly.rc",
            embed_resource::ParamsMacrosAndIncludeDirs(&macros, &include_dirs),
        )
        .manifest_required()
        .expect("failed to compile Windows resource file packaging/windows/zaly.rc");
    }

    #[cfg(target_os = "linux")]
    {
        use std::path::Path;
        // On Fedora/RHEL systems without `libxkbcommon-x11-devel`, the runtime shared object
        // `/usr/lib64/libxkbcommon-x11.so.0` is present while the unversioned `.so` linker symlink
        // is missing. Expose a local symlink in `OUT_DIR` so `-lxkbcommon-x11` resolves cleanly
        // without requiring root or modifying system directories.
        let candidates = [
            "/usr/lib64/libxkbcommon-x11.so.0",
            "/usr/lib/x86_64-linux-gnu/libxkbcommon-x11.so.0",
            "/usr/lib/libxkbcommon-x11.so.0",
        ];
        let has_unversioned = [
            "/usr/lib64/libxkbcommon-x11.so",
            "/usr/lib/x86_64-linux-gnu/libxkbcommon-x11.so",
            "/usr/lib/libxkbcommon-x11.so",
        ]
        .iter()
        .any(|p| Path::new(p).exists());

        if !has_unversioned
            && let Some(target) = candidates.iter().find(|p| Path::new(p).exists())
            && let Ok(out_dir) = std::env::var("OUT_DIR")
        {
            let link_path = Path::new(&out_dir).join("libxkbcommon-x11.so");
            let _ = std::fs::remove_file(&link_path);
            #[cfg(unix)]
            if std::os::unix::fs::symlink(target, &link_path).is_ok() {
                println!("cargo:rustc-link-search=native={out_dir}");
            }
        }
    }
}

fn parse_windows_version(raw: &str) -> (u16, u16, u16, String) {
    let base = raw.split(['-', '+']).next().unwrap_or("0.2.0").trim();
    let mut parts = base.split('.');
    let major = parts
        .next()
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    let minor = parts
        .next()
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    let patch = parts
        .next()
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    let clean = format!("{major}.{minor}.{patch}");
    (major, minor, patch, clean)
}
