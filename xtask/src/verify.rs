//! Full workspace verification gate (`cargo xtask verify`).

use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

use crate::{arch_audit, workspace};

pub fn run(args: &[String]) -> Result<()> {
    let root = workspace::root_dir()?;
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    let require_deny = args.iter().any(|a| a == "--require-deny");
    let audit_args: Vec<String> = args
        .iter()
        .filter(|a| *a != "--require-deny")
        .cloned()
        .collect();

    let steps: &[(&str, &[&str])] = &[
        ("cargo fmt", &["fmt", "--all", "--", "--check"]),
        ("cargo check", &["check", "--workspace", "--all-targets"]),
        (
            "cargo test",
            &["test", "--workspace", "--", "--skip", "live"],
        ),
        (
            "cargo clippy",
            &[
                "clippy",
                "--workspace",
                "--all-targets",
                "--",
                "-D",
                "warnings",
            ],
        ),
    ];

    for (label, cmd_args) in steps {
        println!("[verify] running {label}...");
        let status = Command::new(&cargo)
            .args(*cmd_args)
            .current_dir(&root)
            .status()
            .with_context(|| format!("failed to launch {label}"))?;
        if !status.success() {
            bail!("{label} failed with status {status}");
        }
    }

    let has_cargo_deny = Command::new(&cargo)
        .args(["deny", "--version"])
        .current_dir(&root)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());

    if has_cargo_deny {
        println!("[verify] running cargo deny...");
        let status = Command::new(&cargo)
            .args(["deny", "check", "bans", "licenses", "advisories", "sources"])
            .current_dir(&root)
            .status()
            .context("failed to launch cargo deny")?;
        if !status.success() {
            bail!("cargo deny failed with status {status}");
        }
    } else if require_deny {
        bail!("cargo-deny is required (--require-deny) but was not found in PATH");
    } else {
        println!(
            "[verify] cargo-deny not found in PATH; skipping (pass --require-deny to enforce)."
        );
    }

    arch_audit::run(&audit_args)?;
    println!("[verify] ALL GATES PASSED.");
    Ok(())
}
