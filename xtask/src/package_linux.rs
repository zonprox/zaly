//! Linux release packager (`.deb`, `.rpm`, `.AppImage`, `.tar.gz`) (`cargo xtask package-linux`).
//!
//! Pure-Rust replacement for `scripts/package-linux.sh`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::workspace;

pub fn run(args: &[String]) -> Result<()> {
    let root = workspace::root_dir()?;
    let version = workspace::workspace_version(&root)?;
    let arch = host_arch();
    let deb_arch = if arch == "aarch64" { "arm64" } else { "amd64" };

    let mut no_build = false;
    let mut formats: Vec<String> = Vec::new();
    for arg in args {
        if arg == "--no-build" {
            no_build = true;
        } else {
            formats.push(arg.clone());
        }
    }
    if formats.is_empty() {
        formats = vec![
            "rpm".into(),
            "deb".into(),
            "appimage".into(),
            "tarball".into(),
        ];
    }

    let dist_dir = root.join("dist");
    fs::create_dir_all(&dist_dir)?;

    if !no_build {
        println!("[zaly-pkg] Building release binary (v{version}, {arch})...");
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
        run_cmd(
            Command::new(cargo)
                .args(["build", "--release", "--bin", "zaly"])
                .current_dir(&root),
            "cargo build --release --bin zaly",
        )?;
    }

    let bin = root.join("target/release/zaly");
    if !bin.is_file() {
        bail!("release binary not found at {}", bin.display());
    }

    for fmt in &formats {
        match fmt.as_str() {
            "deb" => build_deb(&root, &dist_dir, &bin, &version, deb_arch)?,
            "rpm" => build_rpm(&root, &dist_dir, &bin, &version, arch)?,
            "appimage" => build_appimage(&root, &dist_dir, &bin, &version, arch)?,
            "tarball" => build_tarball(&root, &dist_dir, &bin, &version, arch)?,
            other => bail!("unknown Linux package format: {other}"),
        }
    }

    println!("[zaly-pkg] Output artifacts in {}:", dist_dir.display());
    for entry in fs::read_dir(&dist_dir)? {
        let entry = entry?;
        let meta = entry.metadata()?;
        println!(
            "  {:>10} bytes  {}",
            meta.len(),
            entry.file_name().to_string_lossy()
        );
    }
    Ok(())
}

fn build_deb(root: &Path, dist: &Path, bin: &Path, version: &str, deb_arch: &str) -> Result<()> {
    println!("[zaly-pkg] Packaging .deb ({deb_arch})...");
    let out_file = dist.join(format!("zaly_{version}_{deb_arch}.deb"));
    if command_exists("cargo-deb") {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
        run_cmd(
            Command::new(cargo)
                .args(["deb", "-p", "zaly", "--no-build", "--output"])
                .arg(&out_file)
                .current_dir(root),
            "cargo deb",
        )?;
        return Ok(());
    }

    if !command_exists("dpkg-deb") {
        println!("[zaly-pkg] SKIP .deb: install cargo-deb or dpkg-deb");
        return Ok(());
    }

    let stage = dist.join(".stage-deb");
    let _ = fs::remove_dir_all(&stage);
    fs::create_dir_all(stage.join("DEBIAN"))?;
    install_file(bin, &stage.join("usr/bin/zaly"), 0o755)?;
    install_file(
        &root.join("packaging/linux/zaly.desktop"),
        &stage.join("usr/share/applications/zaly.desktop"),
        0o644,
    )?;
    install_file(
        &root.join("packaging/linux/vn.muoi.zaly.metainfo.xml"),
        &stage.join("usr/share/metainfo/vn.muoi.zaly.metainfo.xml"),
        0o644,
    )?;
    install_file(
        &root.join("assets/branding/zaly.png"),
        &stage.join("usr/share/icons/hicolor/256x256/apps/zaly.png"),
        0o644,
    )?;

    let control = format!(
        "Package: zaly\n\
         Version: {version}\n\
         Section: net\n\
         Priority: optional\n\
         Architecture: {deb_arch}\n\
         Maintainer: Muối\n\
         Depends: libvulkan1, libwayland-client0, libxkbcommon0\n\
         Recommends: ffmpeg\n\
         Description: Zaly - Native GPU-accelerated Rust desktop client for Zalo by Muối (GPUI)\n"
    );
    fs::write(stage.join("DEBIAN/control"), control)?;

    run_cmd(
        Command::new("dpkg-deb")
            .args(["--build", "--root-owner-group"])
            .arg(&stage)
            .arg(&out_file),
        "dpkg-deb",
    )?;
    let _ = fs::remove_dir_all(&stage);
    Ok(())
}

fn build_rpm(root: &Path, dist: &Path, bin: &Path, version: &str, arch: &str) -> Result<()> {
    println!("[zaly-pkg] Packaging .rpm ({arch})...");
    if command_exists("cargo-generate-rpm") {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
        run_cmd(
            Command::new(cargo)
                .args(["generate-rpm", "-p", "apps/zaly-desktop", "--output"])
                .arg(dist)
                .current_dir(root),
            "cargo generate-rpm",
        )?;
        return Ok(());
    }

    if !command_exists("rpmbuild") {
        println!("[zaly-pkg] SKIP .rpm: install cargo-generate-rpm or rpm-build");
        return Ok(());
    }

    let top = dist.join(".rpmbuild");
    let _ = fs::remove_dir_all(&top);
    for sub in ["BUILD", "RPMS", "SOURCES", "SPECS", "SRPMS"] {
        fs::create_dir_all(top.join(sub))?;
    }

    let spec = format!(
        "Name:           zaly\n\
         Version:        {version}\n\
         Release:        1%{{?dist}}\n\
         Summary:        Zaly - Native GPU-accelerated Rust desktop client for Zalo by Muối\n\
         License:        GPL-3.0-only\n\
         Requires:       vulkan-loader, libxkbcommon\n\
         Recommends:     ffmpeg-free\n\
         %global debug_package %{{nil}}\n\
         \n\
         %description\n\
         Zaly (a product by Muối) is a native GPU-accelerated Rust desktop client for Zalo built with GPUI.\n\
         \n\
         %install\n\
         install -Dm755 \"{bin}\" %{{buildroot}}/usr/bin/zaly\n\
         install -Dm644 \"{desktop}\" %{{buildroot}}/usr/share/applications/zaly.desktop\n\
         install -Dm644 \"{meta}\" %{{buildroot}}/usr/share/metainfo/vn.muoi.zaly.metainfo.xml\n\
         install -Dm644 \"{icon}\" %{{buildroot}}/usr/share/icons/hicolor/256x256/apps/zaly.png\n\
         \n\
         %files\n\
         /usr/bin/zaly\n\
         /usr/share/applications/zaly.desktop\n\
         /usr/share/metainfo/vn.muoi.zaly.metainfo.xml\n\
         /usr/share/icons/hicolor/256x256/apps/zaly.png\n\
         \n\
         %changelog\n\
         * Sat Dec 12 2026 Muối <noreply@users.noreply.github.com> - {version}-1\n\
         - Release Zaly {version}\n",
        bin = bin.display(),
        desktop = root.join("packaging/linux/zaly.desktop").display(),
        meta = root
            .join("packaging/linux/vn.muoi.zaly.metainfo.xml")
            .display(),
        icon = root.join("assets/branding/zaly.png").display(),
    );
    let spec_path = top.join("SPECS/zaly.spec");
    fs::write(&spec_path, spec)?;

    run_cmd(
        Command::new("rpmbuild")
            .arg("--define")
            .arg(format!("_topdir {}", top.display()))
            .arg("-bb")
            .arg(&spec_path),
        "rpmbuild",
    )?;

    copy_rpms(&top.join("RPMS"), dist)?;
    let _ = fs::remove_dir_all(&top);
    Ok(())
}

fn build_appimage(root: &Path, dist: &Path, bin: &Path, version: &str, arch: &str) -> Result<()> {
    println!("[zaly-pkg] Packaging .AppImage ({arch})...");
    let appdir = dist.join("Zaly.AppDir");
    let _ = fs::remove_dir_all(&appdir);

    install_file(bin, &appdir.join("usr/bin/zaly"), 0o755)?;
    let desktop = root.join("packaging/linux/zaly.desktop");
    install_file(&desktop, &appdir.join("zaly.desktop"), 0o644)?;
    install_file(
        &desktop,
        &appdir.join("usr/share/applications/zaly.desktop"),
        0o644,
    )?;
    install_file(
        &root.join("packaging/linux/vn.muoi.zaly.metainfo.xml"),
        &appdir.join("usr/share/metainfo/vn.muoi.zaly.metainfo.xml"),
        0o644,
    )?;
    let icon = root.join("assets/branding/zaly.png");
    install_file(&icon, &appdir.join("zaly.png"), 0o644)?;
    install_file(
        &icon,
        &appdir.join("usr/share/icons/hicolor/256x256/apps/zaly.png"),
        0o644,
    )?;

    let apprun = appdir.join("AppRun");
    fs::write(
        &apprun,
        "#!/usr/bin/env bash\nHERE=\"$(dirname \"$(readlink -f \"$0\")\")\"\nexec \"$HERE/usr/bin/zaly\" \"$@\"\n",
    )?;
    set_unix_mode(&apprun, 0o755)?;

    if command_exists("appimagetool") {
        let out_img = dist.join(format!("Zaly-{version}-{arch}.AppImage"));
        run_cmd(
            Command::new("appimagetool")
                .env("ARCH", arch)
                .arg(&appdir)
                .arg(&out_img),
            "appimagetool",
        )?;
        let _ = fs::remove_dir_all(&appdir);
    } else {
        println!(
            "[zaly-pkg] AppDir staged at {} (install appimagetool to finalize .AppImage)",
            appdir.display()
        );
    }
    Ok(())
}

fn build_tarball(root: &Path, dist: &Path, bin: &Path, version: &str, arch: &str) -> Result<()> {
    println!("[zaly-pkg] Packaging portable .tar.gz ({arch})...");
    if !command_exists("tar") {
        println!("[zaly-pkg] SKIP .tar.gz: install `tar`");
        return Ok(());
    }
    let folder = format!("zaly-{version}-linux-{arch}");
    let stage = dist.join(&folder);
    let _ = fs::remove_dir_all(&stage);

    install_file(bin, &stage.join("zaly"), 0o755)?;
    install_file(
        &root.join("packaging/linux/zaly.desktop"),
        &stage.join("zaly.desktop"),
        0o644,
    )?;
    install_file(
        &root.join("packaging/linux/vn.muoi.zaly.metainfo.xml"),
        &stage.join("vn.muoi.zaly.metainfo.xml"),
        0o644,
    )?;
    install_file(
        &root.join("assets/branding/zaly.png"),
        &stage.join("zaly.png"),
        0o644,
    )?;
    install_file(&root.join("LICENSE"), &stage.join("LICENSE"), 0o644)?;
    install_file(&root.join("README.md"), &stage.join("README.md"), 0o644)?;

    let out_tar = dist.join(format!("{folder}.tar.gz"));
    run_cmd(
        Command::new("tar")
            .args(["-czf"])
            .arg(&out_tar)
            .arg("-C")
            .arg(dist)
            .arg(&folder),
        "tar -czf",
    )?;
    let _ = fs::remove_dir_all(&stage);
    Ok(())
}

fn copy_rpms(dir: &Path, dist: &Path) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            copy_rpms(&path, dist)?;
        } else if path.extension().and_then(|e| e.to_str()) == Some("rpm") {
            let dest = dist.join(entry.file_name());
            fs::copy(&path, &dest)?;
        }
    }
    Ok(())
}

fn install_file(src: &Path, dest: &Path, mode: u32) -> Result<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::copy(src, dest).with_context(|| format!("copy {} -> {}", src.display(), dest.display()))?;
    set_unix_mode(dest, mode)
}

#[cfg(unix)]
fn set_unix_mode(path: &Path, mode: u32) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    Ok(())
}

#[cfg(not(unix))]
fn set_unix_mode(_path: &Path, _mode: u32) -> Result<()> {
    Ok(())
}

fn host_arch() -> &'static str {
    std::env::consts::ARCH
}

fn command_exists(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| {
        let candidate: PathBuf = dir.join(name);
        candidate.is_file()
    })
}

fn run_cmd(cmd: &mut Command, label: &str) -> Result<()> {
    let status = cmd
        .status()
        .with_context(|| format!("failed to launch `{label}`"))?;
    if !status.success() {
        bail!("`{label}` exited with status {status}");
    }
    Ok(())
}
