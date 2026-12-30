//! Typed CLI flag & `ZalyAppConfig` parser for the `zaly` binary.

#[cfg(test)]
use std::collections::BTreeMap;

use zalo_domain::config::ZalyAppConfig;
use zalo_domain::model::auth::AccountProfileTarget;
use zalo_domain::paths::validate_account_uid;
use zaly_ui::features::extract_zalo_group_invite_link;

const DEFAULT_API_WATCH_SECS: u64 = 60;
const MIN_API_WATCH_SECS: u64 = 5;

/// Headless API diagnostics run mode (`--api-check` or `--api-watch [n]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApiCheckMode {
    /// Run all API probes once and exit with status 0/1.
    Single,
    /// Run API probes continuously every `interval_secs` seconds.
    Watch { interval_secs: u64 },
}

/// Parsed CLI options combined with [`ZalyAppConfig`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CliOptions {
    pub api_check: Option<ApiCheckMode>,
    pub self_test: bool,
    pub headless: bool,
    pub minimized: bool,
    pub autostart: bool,
    pub account_uid: Option<String>,
    pub add_account: bool,
    pub open_invite_url: Option<String>,
    pub app_config: ZalyAppConfig,
}

impl CliOptions {
    /// Return formatted CLI usage and flag documentation for `--help` / `-h`.
    pub fn help_text() -> &'static str {
        concat!(
            "Zaly ",
            env!("CARGO_PKG_VERSION"),
            " — Native GPU-accelerated desktop client for Zalo\n\n",
            "USAGE:\n",
            "    zaly [FLAGS] [URL]\n\n",
            "FLAGS:\n",
            "    --minimized              Start minimized to the system tray (env: ZALY_MINIMIZED=1)\n",
            "    --autostart              Launched automatically at OS login (honors start-minimized)\n",
            "    --account <UID>          Launch or focus a specific account profile window\n",
            "    --add-account            Open a staging QR login window to add another account (max 3)\n",
            "    --open-link <URL>        Open a validated zalo.me/g/ group invite link in-app\n",
            "    --lavapipe               Force Mesa Lavapipe software Vulkan ICD on Linux (env: ZALY_LAVAPIPE=1)\n",
            "    --api-check              Run headless live API health probes once and exit (env: ZALY_API_CHECK=1)\n",
            "    --api-watch [SECONDS]    Run headless live API probes every N seconds (min 5, default 60; env: ZALY_API_WATCH)\n",
            "    --self-test              Enable startup smoke self-test mode (env: ZALY_SELF_TEST=1)\n",
            "    --headless               Skip showing/focusing the main window during self-test (env: ZALY_HEADLESS=1)\n",
            "    -h, --help               Print this help information and exit\n",
        )
    }

    /// Parse options from process arguments and environment variables.
    pub fn parse() -> Self {
        let args: Vec<String> = std::env::args().collect();
        if args.iter().skip(1).any(|a| a == "--help" || a == "-h") {
            println!("{}", Self::help_text());
            std::process::exit(0);
        }
        Self::from_args_and_lookup(
            args,
            |k| std::env::var(k).ok(),
            option_env!("ZALY_UPDATER_PUBKEY"),
        )
    }

    /// Pure constructor accepting explicit arguments and an env lookup map (testable without mutating env).
    #[cfg(test)]
    pub fn from_args_and_map<I, S>(
        args: I,
        env_map: &BTreeMap<String, String>,
        updater_pubkey_b64: Option<&'static str>,
    ) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        Self::from_args_and_lookup(args, |k| env_map.get(k).cloned(), updater_pubkey_b64)
    }

    /// Parse CLI flags and environment variables via a generic lookup function.
    pub fn from_args_and_lookup<I, S>(
        args: I,
        mut env: impl FnMut(&str) -> Option<String>,
        updater_pubkey_b64: Option<&'static str>,
    ) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut app_config = ZalyAppConfig::from_lookup(&mut env, updater_pubkey_b64);
        let arg_list: Vec<String> = args.into_iter().map(|s| s.as_ref().to_string()).collect();

        let mut cli_api_watch: Option<u64> = None;
        let mut cli_api_check = false;
        let mut cli_self_test = false;
        let mut cli_headless = false;
        let mut cli_minimized = false;
        let mut cli_autostart = false;
        let mut cli_account_uid: Option<String> = None;
        let mut cli_add_account = false;
        let mut cli_open_invite_url: Option<String> = None;
        let mut cli_lavapipe = false;

        let mut i = 1usize;
        while i < arg_list.len() {
            let arg = arg_list[i].as_str();
            match arg {
                "--api-watch" => {
                    let next_secs = arg_list
                        .get(i + 1)
                        .filter(|s| !s.starts_with('-'))
                        .and_then(|s| s.trim().parse::<u64>().ok());
                    if next_secs.is_some() {
                        i += 1;
                    }
                    cli_api_watch = Some(
                        next_secs
                            .unwrap_or(DEFAULT_API_WATCH_SECS)
                            .max(MIN_API_WATCH_SECS),
                    );
                }
                "--api-check" => cli_api_check = true,
                "--self-test" => cli_self_test = true,
                "--headless" => cli_headless = true,
                "--minimized" => cli_minimized = true,
                "--autostart" => cli_autostart = true,
                "--add-account" => cli_add_account = true,
                "--lavapipe" => cli_lavapipe = true,
                "--account" => {
                    if let Some(raw_uid) = arg_list.get(i + 1)
                        && !raw_uid.starts_with('-')
                    {
                        i += 1;
                        if let Some(clean_uid) = validate_account_uid(raw_uid) {
                            cli_account_uid = Some(clean_uid.to_string());
                        }
                    }
                }
                "--open-link" => {
                    if let Some(raw_url) = arg_list.get(i + 1)
                        && !raw_url.starts_with('-')
                    {
                        i += 1;
                        if cli_open_invite_url.is_none() {
                            cli_open_invite_url = extract_zalo_group_invite_link(raw_url);
                        }
                    }
                }
                _ if !arg.starts_with('-') && cli_open_invite_url.is_none() => {
                    cli_open_invite_url = extract_zalo_group_invite_link(arg);
                }
                _ => {}
            }
            i += 1;
        }

        if let Some(rest_uid) = arg_list
            .iter()
            .skip(1)
            .find_map(|a| a.strip_prefix("--account="))
            .and_then(validate_account_uid)
            && cli_account_uid.is_none()
        {
            cli_account_uid = Some(rest_uid.to_string());
        }
        if let Some(rest_url) = arg_list
            .iter()
            .skip(1)
            .find_map(|a| a.strip_prefix("--open-link="))
            && cli_open_invite_url.is_none()
        {
            cli_open_invite_url = extract_zalo_group_invite_link(rest_url);
        }

        let api_check = if let Some(interval_secs) = cli_api_watch {
            Some(ApiCheckMode::Watch { interval_secs })
        } else if let Some(raw_watch) = env("ZALY_API_WATCH") {
            let interval_secs = raw_watch
                .trim()
                .parse::<u64>()
                .unwrap_or(DEFAULT_API_WATCH_SECS)
                .max(MIN_API_WATCH_SECS);
            Some(ApiCheckMode::Watch { interval_secs })
        } else if cli_api_check || is_truthy_flag(env("ZALY_API_CHECK").as_deref()) {
            Some(ApiCheckMode::Single)
        } else {
            None
        };

        let self_test = cli_self_test || is_truthy_flag(env("ZALY_SELF_TEST").as_deref());
        let headless = cli_headless || is_truthy_flag(env("ZALY_HEADLESS").as_deref());
        let minimized = cli_minimized || is_truthy_flag(env("ZALY_MINIMIZED").as_deref());

        if self_test {
            app_config.self_test = true;
        }
        if headless {
            app_config.headless = true;
        }
        if cli_lavapipe {
            app_config.lavapipe = true;
        }
        match api_check {
            Some(ApiCheckMode::Single) => app_config.api_check = true,
            Some(ApiCheckMode::Watch { interval_secs }) => {
                app_config.api_watch_secs = Some(interval_secs);
            }
            None => {}
        }

        Self {
            api_check,
            self_test,
            headless,
            minimized,
            autostart: cli_autostart,
            account_uid: cli_account_uid,
            add_account: cli_add_account,
            open_invite_url: cli_open_invite_url,
            app_config,
        }
    }

    /// Resolve the startup [`AccountProfileTarget`] from `--account` / `--add-account`.
    pub fn account_profile_target(&self) -> AccountProfileTarget {
        if let Some(ref uid) = self.account_uid {
            AccountProfileTarget::Account(uid.clone())
        } else if self.add_account {
            AccountProfileTarget::AddAccountStaging
        } else {
            AccountProfileTarget::PrimaryOrDefault
        }
    }

    /// Return `true` when both self-test and headless flags are active.
    pub fn is_headless_self_test(&self) -> bool {
        self.self_test && self.headless
    }
}

fn is_truthy_flag(val: Option<&str>) -> bool {
    val.map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_default_empty_options() {
        let env = BTreeMap::new();
        let opts = CliOptions::from_args_and_map(["zaly"], &env, None);
        assert_eq!(opts.api_check, None);
        assert!(!opts.self_test);
        assert!(!opts.headless);
        assert!(!opts.minimized);
        assert!(!opts.is_headless_self_test());
        assert!(!opts.app_config.self_test);
        assert!(!opts.app_config.headless);
        assert!(!opts.app_config.lavapipe);
    }

    #[test]
    fn parses_api_check_and_api_watch_cli_flags_and_clamps_interval() {
        let env = BTreeMap::new();

        let single = CliOptions::from_args_and_map(["zaly", "--api-check"], &env, None);
        assert_eq!(single.api_check, Some(ApiCheckMode::Single));
        assert!(single.app_config.api_check);

        let default_watch = CliOptions::from_args_and_map(["zaly", "--api-watch"], &env, None);
        assert_eq!(
            default_watch.api_check,
            Some(ApiCheckMode::Watch { interval_secs: 60 })
        );
        assert_eq!(default_watch.app_config.api_watch_secs, Some(60));

        let clamped = CliOptions::from_args_and_map(["zaly", "--api-watch", "2"], &env, None);
        assert_eq!(
            clamped.api_check,
            Some(ApiCheckMode::Watch { interval_secs: 5 })
        );
        assert_eq!(clamped.app_config.api_watch_secs, Some(5));
    }

    #[test]
    fn parses_api_check_and_api_watch_from_env() {
        let mut env = BTreeMap::new();
        env.insert("ZALY_API_CHECK".into(), "true".into());
        let single = CliOptions::from_args_and_map(["zaly"], &env, None);
        assert_eq!(single.api_check, Some(ApiCheckMode::Single));

        env.insert("ZALY_API_WATCH".into(), "3".into());
        let watch = CliOptions::from_args_and_map(["zaly"], &env, None);
        assert_eq!(
            watch.api_check,
            Some(ApiCheckMode::Watch { interval_secs: 5 })
        );

        env.insert("ZALY_API_WATCH".into(), "invalid".into());
        let fallback = CliOptions::from_args_and_map(["zaly"], &env, None);
        assert_eq!(
            fallback.api_check,
            Some(ApiCheckMode::Watch { interval_secs: 60 })
        );
    }

    #[test]
    fn parses_self_test_and_headless_flags_and_env() {
        let env = BTreeMap::new();
        let ui_self = CliOptions::from_args_and_map(["zaly", "--self-test"], &env, None);
        assert!(ui_self.self_test);
        assert!(!ui_self.headless);
        assert!(!ui_self.is_headless_self_test());
        assert!(ui_self.app_config.self_test);
        assert!(!ui_self.app_config.headless);

        let headless_only = CliOptions::from_args_and_map(["zaly", "--headless"], &env, None);
        assert!(!headless_only.self_test);
        assert!(headless_only.headless);
        assert!(!headless_only.is_headless_self_test());
        assert!(!headless_only.app_config.self_test);
        assert!(headless_only.app_config.headless);

        let headless_self =
            CliOptions::from_args_and_map(["zaly", "--self-test", "--headless"], &env, None);
        assert!(headless_self.is_headless_self_test());
        assert!(headless_self.app_config.self_test);
        assert!(headless_self.app_config.headless);

        let mut env_headless = BTreeMap::new();
        env_headless.insert("ZALY_HEADLESS".into(), "true".into());
        let from_env_headless = CliOptions::from_args_and_map(["zaly"], &env_headless, None);
        assert!(!from_env_headless.self_test);
        assert!(from_env_headless.headless);
        assert!(from_env_headless.app_config.headless);

        let mut env_self = BTreeMap::new();
        env_self.insert("ZALY_SELF_TEST".into(), "yes".into());
        env_self.insert("ZALY_HEADLESS".into(), "1".into());
        let from_env = CliOptions::from_args_and_map(["zaly"], &env_self, Some("pubkey=="));
        assert!(from_env.is_headless_self_test());
        assert!(from_env.app_config.self_test);
        assert!(from_env.app_config.headless);
        assert_eq!(from_env.app_config.updater_pubkey_b64, Some("pubkey=="));
    }

    #[test]
    fn parses_minimized_flag_and_env_fallback() {
        let empty = BTreeMap::new();
        let cli_min = CliOptions::from_args_and_map(["zaly", "--minimized"], &empty, None);
        assert!(cli_min.minimized);
        assert!(!cli_min.app_config.lavapipe);

        for truthy in ["1", "true", "TRUE", "yes", " Yes "] {
            let mut env = BTreeMap::new();
            env.insert("ZALY_MINIMIZED".into(), truthy.into());
            let opts = CliOptions::from_args_and_map(["zaly"], &env, None);
            assert!(opts.minimized, "expected minimized=true for {truthy:?}");
        }

        for falsy in ["0", "false", "no", "", "maybe"] {
            let mut env = BTreeMap::new();
            env.insert("ZALY_MINIMIZED".into(), falsy.into());
            let opts = CliOptions::from_args_and_map(["zaly"], &env, None);
            assert!(!opts.minimized, "expected minimized=false for {falsy:?}");
        }
    }

    #[test]
    fn parses_lavapipe_flag_and_env_fallback() {
        let empty = BTreeMap::new();
        let cli_lvp = CliOptions::from_args_and_map(["zaly", "--lavapipe"], &empty, None);
        assert!(cli_lvp.app_config.lavapipe);
        assert!(!cli_lvp.minimized);

        let mut env = BTreeMap::new();
        env.insert("ZALY_LAVAPIPE".into(), "1".into());
        let env_lvp = CliOptions::from_args_and_map(["zaly"], &env, None);
        assert!(env_lvp.app_config.lavapipe);
    }

    #[test]
    fn parses_combined_flags_and_help_text_documents_all_flags() {
        let env = BTreeMap::new();
        let combined = CliOptions::from_args_and_map(
            [
                "zaly",
                "--minimized",
                "--lavapipe",
                "--self-test",
                "--headless",
            ],
            &env,
            None,
        );
        assert!(combined.minimized);
        assert!(combined.app_config.lavapipe);
        assert!(combined.self_test);
        assert!(combined.headless);
        assert!(combined.is_headless_self_test());
        assert!(combined.app_config.self_test);
        assert!(combined.app_config.headless);

        let help = CliOptions::help_text();
        for token in [
            "--minimized",
            "ZALY_MINIMIZED",
            "--autostart",
            "--account",
            "--add-account",
            "--open-link",
            "--lavapipe",
            "ZALY_LAVAPIPE",
            "--api-check",
            "--api-watch",
            "--self-test",
            "--headless",
            "--help",
        ] {
            assert!(help.contains(token), "help_text missing {token}");
        }
    }

    #[test]
    fn parses_autostart_multi_account_and_invite_url_strictly() {
        let env = BTreeMap::new();
        let auto = CliOptions::from_args_and_map(["zaly", "--autostart"], &env, None);
        assert!(auto.autostart);
        assert_eq!(
            auto.account_profile_target(),
            AccountProfileTarget::PrimaryOrDefault
        );

        let acct = CliOptions::from_args_and_map(["zaly", "--account", "123456"], &env, None);
        assert_eq!(acct.account_uid.as_deref(), Some("123456"));
        assert_eq!(
            acct.account_profile_target(),
            AccountProfileTarget::Account("123456".into())
        );

        let bad_acct = CliOptions::from_args_and_map(["zaly", "--account", "../evil"], &env, None);
        assert_eq!(bad_acct.account_uid, None);
        assert_eq!(
            bad_acct.account_profile_target(),
            AccountProfileTarget::PrimaryOrDefault
        );

        let add = CliOptions::from_args_and_map(["zaly", "--add-account"], &env, None);
        assert!(add.add_account);
        assert_eq!(
            add.account_profile_target(),
            AccountProfileTarget::AddAccountStaging
        );

        let pos_invite = CliOptions::from_args_and_map(
            ["zaly", "http://www.zalo.me/g/team_01-a/?utm=1"],
            &env,
            None,
        );
        assert_eq!(
            pos_invite.open_invite_url.as_deref(),
            Some("https://zalo.me/g/team_01-a")
        );

        let flag_invite = CliOptions::from_args_and_map(
            ["zaly", "--open-link", "https://zalo.me/g/xyz789"],
            &env,
            None,
        );
        assert_eq!(
            flag_invite.open_invite_url.as_deref(),
            Some("https://zalo.me/g/xyz789")
        );

        let evil_invite =
            CliOptions::from_args_and_map(["zaly", "https://evil.com/g/abc123"], &env, None);
        assert_eq!(evil_invite.open_invite_url, None);

        let evil_flag = CliOptions::from_args_and_map(
            ["zaly", "--open-link", "https://zalo.me.evil.com/g/abc"],
            &env,
            None,
        );
        assert_eq!(evil_flag.open_invite_url, None);

        let missing_link_arg =
            CliOptions::from_args_and_map(["zaly", "--open-link", "--add-account"], &env, None);
        assert_eq!(missing_link_arg.open_invite_url, None);
        assert!(missing_link_arg.add_account);
    }
}
