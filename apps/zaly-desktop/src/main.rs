//! Zaly — Pure-Rust desktop messaging & calling client on GPUI (A product by Muối).
#![deny(unsafe_code)]
#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

mod bootstrap;
mod bootstrap_accounts;
mod bootstrap_geometry;
mod cli;
mod menus;
mod selftest;

fn main() {
    let opts = cli::CliOptions::parse();
    if let Some(mode) = opts.api_check {
        let code = selftest::run_headless_api_check(mode, &opts.app_config);
        std::process::exit(code);
    }

    zaly_platform::process::init_process_early(&opts.app_config);
    zaly_platform::process::install_panic_hook(None, env!("CARGO_PKG_VERSION"));
    bootstrap::run(opts);
}
