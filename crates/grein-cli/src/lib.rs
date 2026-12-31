pub mod args;
pub mod bootstrap;
pub mod client;
pub mod daemon;
pub mod daemon_ctl;
pub mod daemon_spawn;
pub mod discovery;
pub mod doctor;
pub mod engine;
pub mod headless;
pub mod mcp;
pub mod profiles_cmd;
pub mod remote;
pub mod sandbox_prefs;
pub mod settings_cmd;
pub mod skills_discovery;
pub mod standalone;
pub mod subagent_watch;
pub mod terminal;

#[cfg(test)]
pub(crate) mod test_bind;
#[cfg(test)]
mod tests_daemon;
#[cfg(test)]
mod tests_daemon_extra;

pub use args::{
    AgentsArgs, AttachArgs, Cli, Command, DaemonArgs, DaemonCommand, DaemonStatusArgs, DoctorArgs,
    InputFormatArg, McpArgs, OutputFormatArg, ProfileArgs, ProfileCommand, ProfileFormatArg,
    SettingsArgs, SettingsCommand, SettingsExportArgs, SettingsImportArgs, StatusArgs,
    TerminalArgs, TerminalCommand, TerminalSetupArgs, TerminalStatusArgs, ThemeArgs, ThemeCommand,
    ThemeExportArgs, ThemeImportArgs, ThreadsArgs,
};
pub use bootstrap::validate_remote_cli_args;
pub use client::{connect_to_daemon, DaemonClient};
pub use daemon::{
    default_db_path, default_socket_path, resolve_state_dir, run_daemon_with_socket,
    run_daemon_with_socket_and_db,
};
pub use discovery::{
    discover_acp_agents, resolve_agents_configuration, AcpAgent, AcpAgentKind, DiscoveryError,
};
pub use doctor::{collect_doctor_report, handle_doctor, CheckStatus, DoctorCheck, DoctorReport};
pub use engine::{
    DaemonEngine, EngineClient, EngineError, EngineEvent, InProcessEngine,
    PermissionDecisionPayload, ReviewInboxPort, SessionSnapshot, ThreadSummary, TurnDispatchResult,
    UnixSocketEngineClient,
};
pub use headless::{handle_agents, handle_status, handle_threads, AgentOutput, StatusOutput};
pub use profiles_cmd::{handle_profile, handle_profile_with, run_default_editor};
pub use remote::ssh_provider::SshSocketForwardProvider;
pub use remote::{
    RemoteDaemonPoolPort, RemoteError, RemoteTarget, RemoteTransportPort, RemoteTunnelHandle,
    SshRemoteDaemonPool,
};
pub use settings_cmd::{export_theme_string, handle_settings, handle_theme};
pub use standalone::{create_in_process_client, run_standalone, InProcessClient, StandaloneError};

#[cfg(test)]
pub(crate) mod test_env {
    use std::ffi::OsString;
    use std::path::Path;

    static XDG_ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    pub(crate) struct XdgEnvGuard {
        saved: Vec<(&'static str, Option<OsString>)>,
        _lock: tokio::sync::MutexGuard<'static, ()>,
    }

    impl XdgEnvGuard {
        fn apply(base: &Path, lock: tokio::sync::MutexGuard<'static, ()>) -> Self {
            let vars = [
                ("GREIN_DATA_DIR", base.join("xdg-data")),
                ("GREIN_STATE_DIR", base.join("xdg-state")),
                ("GREIN_CACHE_DIR", base.join("xdg-cache")),
                ("GREIN_RUNTIME_DIR", base.join("xdg-runtime")),
                ("XDG_DATA_HOME", base.join("xdg-data-home")),
                ("XDG_STATE_HOME", base.join("xdg-state-home")),
                ("XDG_CACHE_HOME", base.join("xdg-cache-home")),
                ("XDG_RUNTIME_DIR", base.join("xdg-runtime-dir")),
            ];
            let mut saved = Vec::with_capacity(vars.len());
            for (key, dir) in vars {
                std::fs::create_dir_all(&dir).expect("create xdg test dir");
                let canon = std::fs::canonicalize(&dir).unwrap_or(dir);
                saved.push((key, std::env::var_os(key)));
                std::env::set_var(key, &canon);
            }
            Self { saved, _lock: lock }
        }
    }

    impl Drop for XdgEnvGuard {
        fn drop(&mut self) {
            for (key, prev) in self.saved.drain(..) {
                match prev {
                    Some(val) => std::env::set_var(key, val),
                    None => std::env::remove_var(key),
                }
            }
        }
    }

    pub(crate) async fn isolate_xdg(base: &Path) -> XdgEnvGuard {
        let lock = XDG_ENV_LOCK.lock().await;
        XdgEnvGuard::apply(base, lock)
    }

    pub(crate) fn isolate_xdg_blocking(base: &Path) -> XdgEnvGuard {
        let lock = XDG_ENV_LOCK.blocking_lock();
        XdgEnvGuard::apply(base, lock)
    }

    #[cfg(unix)]
    pub(crate) fn write_executable_script(path: &Path, body: &str) {
        use std::io::Write;
        use std::process::{Command, Stdio};

        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).expect("create script parent dir");
            }
        }
        let mut child = Command::new("/bin/sh")
            .args(["-c", "cat > \"$1\" && chmod 0755 \"$1\"", "sh"])
            .arg(path)
            .stdin(Stdio::piped())
            .spawn()
            .expect("spawn out-of-process script writer");
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(body.as_bytes())
                .expect("write script body to child");
        }
        let status = child.wait().expect("wait for script writer");
        assert!(status.success(), "script writer failed with {status}");
    }

    #[cfg(unix)]
    #[test]
    fn write_executable_script_creates_runnable_file_cleanly() {
        let temp = tempfile::tempdir().expect("tempdir");
        let script = temp.path().join("nested/hello.sh");
        write_executable_script(&script, "#!/bin/sh\nprintf 'ok:%s' \"$1\"\n");
        let out = std::process::Command::new(&script)
            .arg("42")
            .output()
            .expect("execute script");
        assert!(out.status.success(), "script failed: {:?}", out.status);
        assert_eq!(out.stdout, b"ok:42");
    }
}
