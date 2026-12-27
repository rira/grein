use std::io;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use wait_timeout::ChildExt;

use super::{prepare_link_target, LinkOpenerPort, ValidatedLinkTarget};

const OPENER_EXIT_GRACE: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
pub(super) enum TargetOs {
    MacOs,
    Linux,
    Windows,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LinkOpenCommand {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

#[cfg(target_os = "macos")]
fn current_target_os() -> TargetOs {
    TargetOs::MacOs
}

#[cfg(target_os = "linux")]
fn current_target_os() -> TargetOs {
    TargetOs::Linux
}

#[cfg(target_os = "windows")]
fn current_target_os() -> TargetOs {
    TargetOs::Windows
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn current_target_os() -> TargetOs {
    TargetOs::Other
}

fn is_cmd_exe_safe_arg(arg: &str) -> bool {
    !arg.contains([
        '&', '|', '<', '>', '^', '%', '!', '"', '(', ')', ';', '\n', '\r',
    ])
}

pub(super) fn plan_open_commands_for(
    target: &ValidatedLinkTarget,
    os: TargetOs,
    is_wsl: bool,
) -> Vec<LinkOpenCommand> {
    let arg = target.as_open_arg().into_owned();
    match os {
        TargetOs::MacOs => vec![LinkOpenCommand {
            program: "open".to_string(),
            args: vec![arg],
            env: Vec::new(),
        }],
        TargetOs::Linux if is_wsl => {
            let mut cmds = vec![
                LinkOpenCommand {
                    program: "wslview".to_string(),
                    args: vec![arg.clone()],
                    env: Vec::new(),
                },
                LinkOpenCommand {
                    program: "xdg-open".to_string(),
                    args: vec![arg.clone()],
                    env: Vec::new(),
                },
            ];
            if matches!(target, ValidatedLinkTarget::Url(_)) && is_cmd_exe_safe_arg(&arg) {
                cmds.push(LinkOpenCommand {
                    program: "cmd.exe".to_string(),
                    args: vec!["/c".to_string(), "start".to_string(), String::new(), arg],
                    env: Vec::new(),
                });
            }
            cmds
        }
        TargetOs::Linux | TargetOs::Other => vec![LinkOpenCommand {
            program: "xdg-open".to_string(),
            args: vec![arg],
            env: Vec::new(),
        }],
        TargetOs::Windows => vec![LinkOpenCommand {
            program: "powershell.exe".to_string(),
            args: vec![
                "-NoProfile".to_string(),
                "-NonInteractive".to_string(),
                "-WindowStyle".to_string(),
                "Hidden".to_string(),
                "-Command".to_string(),
                "Start-Process -FilePath $env:GREIN_LINK_TARGET".to_string(),
            ],
            env: vec![("GREIN_LINK_TARGET".to_string(), arg)],
        }],
    }
}

fn build_detached_command(plan: &LinkOpenCommand) -> Command {
    let mut cmd = Command::new(&plan.program);
    cmd.args(&plan.args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (key, value) in &plan.env {
        cmd.env(key, value);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    cmd
}

pub(super) fn spawn_and_check(plan: &LinkOpenCommand) -> io::Result<()> {
    let mut child = build_detached_command(plan).spawn()?;
    match child.wait_timeout(OPENER_EXIT_GRACE)? {
        Some(status) => {
            if !status.success() {
                return Err(io::Error::other(format!(
                    "{} exited with status {status}",
                    plan.program
                )));
            }
        }
        None => {
            let _ = std::thread::Builder::new()
                .name("grein-link-reaper".into())
                .spawn(move || {
                    let _ = child.wait();
                });
        }
    }
    Ok(())
}

pub(super) fn run_open_plans_with<F>(
    plans: &[LinkOpenCommand],
    allow_nonzero_fallthrough: bool,
    mut runner: F,
) -> io::Result<()>
where
    F: FnMut(&LinkOpenCommand) -> io::Result<()>,
{
    let mut last_err: Option<io::Error> = None;

    for plan in plans {
        match runner(plan) {
            Ok(()) => return Ok(()),
            Err(err) if allow_nonzero_fallthrough || err.kind() == io::ErrorKind::NotFound => {
                last_err = Some(err);
            }
            Err(err) => return Err(err),
        }
    }

    Err(last_err.unwrap_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "no OS link opener command available",
        )
    }))
}

#[derive(Debug, Default, Clone, Copy)]
pub struct OsLinkOpener;

impl LinkOpenerPort for OsLinkOpener {
    fn open_url(&self, url: &str) -> io::Result<()> {
        let target = prepare_link_target(url)?;
        let os = current_target_os();
        let is_wsl = os == TargetOs::Linux && crate::clipboard::is_wsl_env();
        let plans = plan_open_commands_for(&target, os, is_wsl);
        run_open_plans_with(&plans, is_wsl, spawn_and_check)
    }
}

pub fn default_link_opener() -> Arc<dyn LinkOpenerPort> {
    Arc::new(OsLinkOpener)
}
