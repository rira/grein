use std::io;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use wait_timeout::ChildExt;

use super::{prepare_link_target, LinkOpenerPort, ValidatedLinkTarget};

const OPENER_EXIT_GRACE: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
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
    !arg.contains(['&', '|', '<', '>', '^', '%', '"', '\n', '\r'])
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
        }],
        TargetOs::Linux if is_wsl => {
            let mut cmds = vec![
                LinkOpenCommand {
                    program: "wslview".to_string(),
                    args: vec![arg.clone()],
                },
                LinkOpenCommand {
                    program: "xdg-open".to_string(),
                    args: vec![arg.clone()],
                },
            ];
            if matches!(target, ValidatedLinkTarget::Url(_)) && is_cmd_exe_safe_arg(&arg) {
                cmds.push(LinkOpenCommand {
                    program: "cmd.exe".to_string(),
                    args: vec!["/c".to_string(), "start".to_string(), String::new(), arg],
                });
            }
            cmds
        }
        TargetOs::Linux | TargetOs::Other => vec![LinkOpenCommand {
            program: "xdg-open".to_string(),
            args: vec![arg],
        }],
        TargetOs::Windows => vec![LinkOpenCommand {
            program: "cmd".to_string(),
            args: vec!["/c".to_string(), "start".to_string(), String::new(), arg],
        }],
    }
}

fn build_detached_command(plan: &LinkOpenCommand) -> Command {
    let mut cmd = Command::new(&plan.program);
    cmd.args(&plan.args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    cmd
}

fn spawn_and_check(plan: &LinkOpenCommand) -> io::Result<()> {
    let mut child = build_detached_command(plan).spawn()?;
    if let Some(status) = child.wait_timeout(OPENER_EXIT_GRACE)? {
        if !status.success() {
            return Err(io::Error::other(format!(
                "{} exited with status {status}",
                plan.program
            )));
        }
    }
    Ok(())
}

#[derive(Debug, Default, Clone, Copy)]
pub struct OsLinkOpener;

impl LinkOpenerPort for OsLinkOpener {
    fn open_url(&self, url: &str) -> io::Result<()> {
        let target = prepare_link_target(url)?;
        let is_wsl = current_target_os() == TargetOs::Linux && crate::clipboard::is_wsl_env();
        let plans = plan_open_commands_for(&target, current_target_os(), is_wsl);
        let mut last_not_found: Option<io::Error> = None;

        for plan in &plans {
            match spawn_and_check(plan) {
                Ok(()) => return Ok(()),
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    last_not_found = Some(err);
                }
                Err(err) => return Err(err),
            }
        }

        Err(last_not_found.unwrap_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "no OS link opener command available",
            )
        }))
    }
}

pub fn default_link_opener() -> Arc<dyn LinkOpenerPort> {
    Arc::new(OsLinkOpener)
}
