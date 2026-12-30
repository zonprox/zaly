//! Pure-Rust workspace task runner (`cargo xtask <command>`).
//!
//! Replaces all shell and Python build/release scripts (`scripts/`) with a single
//! type-checked, cross-platform Rust CLI covering verification, architecture auditing,
//! Linux packaging, Ed25519 updater keygen, and signed `latest.json` manifest generation.

#![deny(unsafe_code)]

mod arch_audit;
mod arch_audit_boundaries;
mod gen_branding;
mod package_linux;
mod package_macos;
mod release_manifest;
mod updater_keys;
mod verify;
mod workspace;

use anyhow::{Result, bail};

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let Some(cmd) = args.next() else {
        print_usage();
        return Ok(());
    };
    let rest: Vec<String> = args.collect();

    match cmd.as_str() {
        "verify" => verify::run(&rest),
        "arch-audit" => arch_audit::run(&rest),
        "package-linux" => package_linux::run(&rest),
        "package-macos-dmg" => package_macos::run(&rest),
        "release-manifest" => release_manifest::run(&rest),
        "gen-branding" => gen_branding::run(),
        "gen-updater-keys" => updater_keys::run(),
        "workspace-version" => {
            let root = workspace::root_dir()?;
            println!("{}", workspace::workspace_version(&root)?);
            Ok(())
        }
        "-h" | "--help" | "help" => {
            print_usage();
            Ok(())
        }
        other => {
            print_usage();
            bail!("unknown xtask command: {other}");
        }
    }
}

fn print_usage() {
    eprintln!(
        "\
Usage: cargo xtask <command> [args...]

Commands:
  verify                     Run check, full workspace tests, clippy, and arch-audit
  arch-audit [--strict-loc N] Audit forbidden deps, workspace metadata, and LOC budgets
  package-linux [formats...] Build Linux packages (deb, rpm, appimage, tarball; default: all)
  package-macos-dmg [opts]   Build polished macOS .dmg with background & volume icon
  release-manifest [opts]    Generate latest.json + SHA256SUMS.txt (with Ed25519 signing)
  gen-branding               Regenerate Zaly SVG, PNG, and multi-size ICO branding assets
  gen-updater-keys           Generate an Ed25519 keypair for auto-updater release signing
  workspace-version          Print the unified workspace version from root Cargo.toml"
    );
}
