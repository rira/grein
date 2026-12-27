use std::ffi::OsString;
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};

use grein_core::port::outbound::PreferenceRepository;
use grein_core::prefs::default_prefs_db_path;
use grein_core::profiles::ProfileConfig;
use grein_tui::{LaunchMenuOptions, LaunchMenuProfileOption, ThemePalette};

use super::adapter::{InitialSessionMode, LazyPrefsRepository};
use crate::args::Cli;
use crate::daemon::default_socket_path;
use crate::daemon_ctl;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedLaunch {
    pub sandbox: bool,
    pub initial_mode: InitialSessionMode,
    pub profile_name: Option<String>,
}

pub fn validate_menu_cli(cli: &Cli, stdin_is_tty: bool, stdout_is_tty: bool) -> io::Result<()> {
    if cli.command.is_some() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "--menu cannot be combined with a subcommand",
        ));
    }
    if !stdin_is_tty || !stdout_is_tty {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "grein --menu requires an interactive terminal (TTY)",
        ));
    }
    Ok(())
}

pub fn hydrate_launch_menu_options(
    cli: &Cli,
    prefs_db_path: Option<PathBuf>,
    socket_path: &Path,
) -> LaunchMenuOptions {
    let prefs = LazyPrefsRepository::for_path(prefs_db_path);
    let summaries = prefs
        .list_profile_summaries()
        .unwrap_or_else(|_| vec![ProfileConfig::builtin_default().summary(true)]);
    let profiles: Vec<LaunchMenuProfileOption> = summaries
        .iter()
        .map(LaunchMenuProfileOption::from)
        .collect();
    let default_profile = prefs
        .default_profile()
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let initial_profile = cli
        .profile
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or(default_profile);
    let theme_name = prefs.theme().ok().flatten();
    let theme_overrides = prefs.theme_prefs().unwrap_or_default();
    let theme = ThemePalette::from_prefs(theme_name.as_deref(), &theme_overrides);
    let server_running = daemon_ctl::collect_daemon_status(socket_path).running;

    LaunchMenuOptions {
        server_running,
        initial_sandbox: cli.sandbox,
        initial_start_in_agent: false,
        initial_profile,
        profiles,
        theme,
    }
}

pub fn resolve_launch_plan(cli: &Cli) -> io::Result<Option<ResolvedLaunch>> {
    if !cli.menu {
        return Ok(Some(ResolvedLaunch {
            sandbox: cli.sandbox,
            initial_mode: InitialSessionMode::Terminal,
            profile_name: cli.profile.clone(),
        }));
    }

    validate_menu_cli(cli, io::stdin().is_terminal(), io::stdout().is_terminal())?;
    let opts = hydrate_launch_menu_options(cli, default_prefs_db_path(), &default_socket_path());
    let Some(selection) = grein_tui::run_launch_menu(opts)? else {
        return Ok(None);
    };

    Ok(Some(ResolvedLaunch {
        sandbox: selection.sandbox,
        initial_mode: if selection.start_in_agent {
            InitialSessionMode::Agent
        } else {
            InitialSessionMode::Terminal
        },
        profile_name: selection.profile,
    }))
}

pub fn build_reload_tail_args(
    raw_tail: &[OsString],
    resolved_sandbox: bool,
    resolved_profile: Option<&str>,
) -> Vec<OsString> {
    let resolved_profile = resolved_profile.map(str::trim).filter(|s| !s.is_empty());
    let mut out = Vec::with_capacity(raw_tail.len() + 3);
    let mut passthrough_tail: Option<&[OsString]> = None;
    let mut i = 0usize;
    while i < raw_tail.len() {
        let arg = &raw_tail[i];
        let lossy = arg.to_string_lossy();
        if lossy == "--" {
            passthrough_tail = Some(&raw_tail[i..]);
            break;
        }
        if lossy == "--menu"
            || lossy.starts_with("--menu=")
            || lossy == "--sandbox"
            || lossy.starts_with("--sandbox=")
        {
            i += 1;
            continue;
        }
        if lossy == "-p" || lossy == "--profile" {
            i = (i + 2).min(raw_tail.len());
            continue;
        }
        if lossy.starts_with("--profile=") || (lossy.starts_with("-p") && lossy.len() > 2) {
            i += 1;
            continue;
        }
        out.push(arg.clone());
        i += 1;
    }
    if resolved_sandbox {
        out.push(OsString::from("--sandbox"));
    }
    if let Some(profile) = resolved_profile {
        out.push(OsString::from("-p"));
        out.push(OsString::from(profile));
    }
    if let Some(rest) = passthrough_tail {
        out.extend_from_slice(rest);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_reload_tail_args_covers_sandbox_and_profile_combinations() {
        assert_eq!(
            build_reload_tail_args(&["--menu".into(), "--sandbox".into()], false, None),
            Vec::<OsString>::new()
        );
        assert_eq!(
            build_reload_tail_args(&["--menu".into()], true, Some("prod")),
            vec![
                OsString::from("--sandbox"),
                OsString::from("-p"),
                OsString::from("prod"),
            ]
        );
        assert_eq!(
            build_reload_tail_args(
                &[
                    "--menu=true".into(),
                    "--sandbox=true".into(),
                    "-p".into(),
                    "old".into(),
                    "--profile=other".into(),
                    "-pextra".into(),
                ],
                false,
                None,
            ),
            Vec::<OsString>::new()
        );
        assert_eq!(
            build_reload_tail_args(
                &[
                    "--menu".into(),
                    "-p".into(),
                    "old".into(),
                    "--".into(),
                    "--sandbox".into(),
                    "-p".into(),
                    "kept".into(),
                ],
                true,
                Some("new"),
            ),
            vec![
                OsString::from("--sandbox"),
                OsString::from("-p"),
                OsString::from("new"),
                OsString::from("--"),
                OsString::from("--sandbox"),
                OsString::from("-p"),
                OsString::from("kept"),
            ]
        );
        // Trailing dangling -p does not panic and is stripped cleanly.
        assert_eq!(
            build_reload_tail_args(&["-p".into()], false, None),
            Vec::<OsString>::new()
        );
    }
}
