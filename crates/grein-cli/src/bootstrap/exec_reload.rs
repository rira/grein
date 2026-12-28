use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};

use grein_tui::TuiExitReason;

use super::session_runner::resolve_daemon_paths;
use super::BootstrapConfig;
use crate::daemon::default_daemon_log_path;
use crate::discovery::{ExecutableLocator, WhichExecutableLocator};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExitDisposition {
    Exit,
    Reload,
    ReloadServer { socket_path: PathBuf },
}

fn has_path_separator(raw: &OsStr) -> bool {
    let text = raw.to_string_lossy();
    text.contains('/') || text.contains('\\')
}

pub(crate) fn resolve_reload_executable_with(
    argv0: Option<&OsStr>,
    path_env: Option<&OsStr>,
    current_exe: Option<PathBuf>,
) -> PathBuf {
    let locator = WhichExecutableLocator;
    resolve_reload_executable_with_locator(&locator, argv0, path_env, current_exe)
}

fn resolve_reload_executable_with_locator(
    locator: &dyn ExecutableLocator,
    argv0: Option<&OsStr>,
    path_env: Option<&OsStr>,
    current_exe: Option<PathBuf>,
) -> PathBuf {
    if let Some(raw) = argv0.filter(|s| !s.is_empty()) {
        let raw_path = Path::new(raw);
        if has_path_separator(raw) {
            if locator.is_executable(raw_path) {
                return raw_path.to_path_buf();
            }
        } else if let Some(found) = locator.locate_in_path(raw, path_env) {
            return found;
        }
    }

    if let Some(exe) = current_exe {
        let exe_lossy = exe.to_string_lossy();
        if let Some(stripped) = exe_lossy.strip_suffix(" (deleted)") {
            let candidate = PathBuf::from(stripped);
            if locator.is_executable(&candidate) {
                return candidate;
            }
        }
        if locator.is_executable(&exe) {
            return exe;
        }
    }

    argv0
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("grein"))
}

pub fn resolve_reload_executable(argv0: Option<&OsStr>) -> PathBuf {
    resolve_reload_executable_with(
        argv0,
        std::env::var_os("PATH").as_deref(),
        std::env::current_exe().ok(),
    )
}

pub fn exec_reload_process(argv0: Option<&OsStr>, tail_args: &[OsString]) -> io::Error {
    let exe = resolve_reload_executable(argv0);
    let mut cmd = std::process::Command::new(&exe);
    cmd.args(tail_args);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.exec()
    }
    #[cfg(not(unix))]
    {
        let _ = cmd;
        io::Error::new(
            io::ErrorKind::Unsupported,
            "process reload exec is only supported on Unix",
        )
    }
}

pub(super) fn exit_disposition_for(reason: TuiExitReason, socket_path: &Path) -> ExitDisposition {
    match reason {
        TuiExitReason::Quit => ExitDisposition::Exit,
        TuiExitReason::Reload => ExitDisposition::Reload,
        TuiExitReason::ReloadServer => ExitDisposition::ReloadServer {
            socket_path: socket_path.to_path_buf(),
        },
    }
}

pub(super) fn in_process_exit_disposition(reason: TuiExitReason) -> ExitDisposition {
    match reason {
        TuiExitReason::Quit => ExitDisposition::Exit,
        TuiExitReason::Reload | TuiExitReason::ReloadServer => ExitDisposition::Reload,
    }
}

fn resolve_attach_reload_db_path(
    socket_path: &Path,
    explicit_socket: bool,
    config: &BootstrapConfig,
) -> PathBuf {
    if !explicit_socket || socket_path == config.default_socket_path {
        config.default_db_path.clone()
    } else {
        resolve_daemon_paths(Some(socket_path.to_path_buf()), None, config).1
    }
}

pub(super) async fn handle_attach_exit_reason_with<F>(
    reason: TuiExitReason,
    socket_path: &Path,
    explicit_socket: bool,
    config: &BootstrapConfig,
    spawn_daemon: F,
) -> Result<ExitDisposition, Box<dyn std::error::Error + Send + Sync>>
where
    F: FnOnce(&Path, &Path, &Path) -> io::Result<()>,
{
    match reason {
        TuiExitReason::Quit => Ok(ExitDisposition::Exit),
        TuiExitReason::Reload => Ok(ExitDisposition::Reload),
        TuiExitReason::ReloadServer => {
            crate::daemon_ctl::stop_daemon(socket_path).await?;
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            let db_path = resolve_attach_reload_db_path(socket_path, explicit_socket, config);
            let log_path = default_daemon_log_path();
            spawn_daemon(socket_path, &db_path, &log_path)?;
            Ok(ExitDisposition::Reload)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::bootstrap::adapter::InitialSessionMode;

    fn write_exec(path: &Path) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("mkdir");
        }
        std::fs::write(path, "#!/bin/sh\nexit 0\n").expect("write exec");
        std::fs::set_permissions(path, PermissionsExt::from_mode(0o755)).expect("chmod");
    }

    async fn seed_stale_unix_socket(path: &Path) {
        #[cfg(unix)]
        {
            use std::os::unix::net::UnixListener;
            use std::time::Duration;
            use tokio::time::Instant;

            drop(UnixListener::bind(path).expect("seed stale unix socket"));

            let deadline = Instant::now() + Duration::from_secs(1);
            let mut backoff = Duration::from_millis(10);
            loop {
                let remaining = deadline.saturating_duration_since(Instant::now());
                let last_outcome = if remaining.is_zero() {
                    "deadline expired".to_string()
                } else {
                    match tokio::time::timeout(remaining, tokio::net::UnixStream::connect(path))
                        .await
                    {
                        Ok(Err(err)) if err.kind() == io::ErrorKind::ConnectionRefused => return,
                        Ok(Err(err)) => format!("err: {err}"),
                        Ok(Ok(_)) => "connected".to_string(),
                        Err(_) => "connect timed out".to_string(),
                    }
                };
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    panic!(
                        "stale socket {} did not become ConnectionRefused within 1s ({last_outcome})",
                        path.display()
                    );
                }
                tokio::time::sleep(backoff.min(remaining)).await;
                backoff = (backoff * 2).min(Duration::from_millis(50));
            }
        }
        #[cfg(not(unix))]
        {
            std::fs::write(path, "stale").expect("seed stale unix socket");
        }
    }

    #[test]
    fn resolve_reload_executable_searches_path_for_bare_argv0() {
        let temp = tempfile::tempdir().expect("tempdir");
        let dir1 = temp.path().join("bin1");
        let dir2 = temp.path().join("bin2");
        std::fs::create_dir_all(dir1.join("grein")).expect("mkdir dir1/grein");
        let non_exec = temp.path().join("bin_noexec/grein");
        std::fs::create_dir_all(non_exec.parent().unwrap()).expect("mkdir noexec");
        std::fs::write(&non_exec, "not exec").expect("write non-exec");
        std::fs::set_permissions(&non_exec, PermissionsExt::from_mode(0o644)).expect("chmod 644");

        let real_bin = dir2.join("grein");
        write_exec(&real_bin);

        let path_env =
            std::env::join_paths([dir1.as_path(), non_exec.parent().unwrap(), dir2.as_path()])
                .expect("join_paths");

        let resolved = resolve_reload_executable_with(
            Some(OsStr::new("grein")),
            Some(path_env.as_os_str()),
            Some(PathBuf::from("/old/nix/store/grein (deleted)")),
        );
        assert_eq!(resolved, real_bin);
    }

    #[test]
    fn resolve_reload_executable_prefers_existing_path_argv0_over_deleted_current_exe() {
        let temp = tempfile::tempdir().expect("tempdir");
        let symlink_target = temp.path().join("store-new/bin/grein");
        write_exec(&symlink_target);
        let wrapper = temp.path().join("profile/bin/grein");
        std::fs::create_dir_all(wrapper.parent().unwrap()).expect("mkdir wrapper");
        std::os::unix::fs::symlink(&symlink_target, &wrapper).expect("symlink");

        let resolved = resolve_reload_executable_with(
            Some(wrapper.as_os_str()),
            None,
            Some(temp.path().join("store-old/bin/grein (deleted)")),
        );
        assert_eq!(resolved, wrapper);
    }

    #[test]
    fn resolve_reload_executable_strips_linux_deleted_suffix_on_current_exe() {
        let temp = tempfile::tempdir().expect("tempdir");
        let updated_bin = temp.path().join("cargo-bin/grein");
        write_exec(&updated_bin);
        let deleted_exe = PathBuf::from(format!("{} (deleted)", updated_bin.display()));

        let resolved = resolve_reload_executable_with(
            Some(OsStr::new("grein")),
            Some(OsStr::new("")),
            Some(deleted_exe),
        );
        assert_eq!(resolved, updated_bin);
    }

    #[test]
    fn resolve_reload_executable_falls_back_cleanly_when_nothing_exists() {
        let resolved = resolve_reload_executable_with(
            Some(OsStr::new("grein-missing")),
            Some(OsStr::new("/nonexistent/bin")),
            Some(PathBuf::from("/nonexistent/grein (deleted)")),
        );
        assert_eq!(resolved, PathBuf::from("grein-missing"));
    }

    #[test]
    fn resolve_reload_executable_skips_empty_path_segments() {
        let temp = tempfile::tempdir().expect("tempdir");
        let dir_a = temp.path().join("a");
        let dir_b = temp.path().join("b");
        let bin_b = dir_b.join("grein");
        write_exec(&bin_b);

        let path_with_empty = format!(
            ":{dir_a}::{dir_b}:",
            dir_a = dir_a.display(),
            dir_b = dir_b.display()
        );
        assert_eq!(
            WhichExecutableLocator.locate_in_path(OsStr::new("grein"), Some(OsStr::new(""))),
            None
        );

        let resolved = resolve_reload_executable_with(
            Some(OsStr::new("grein")),
            Some(OsStr::new(&path_with_empty)),
            None,
        );
        assert_eq!(resolved, bin_b);
    }

    #[tokio::test]
    async fn attach_reload_server_stops_and_respawns_for_default_and_explicit_socket() {
        let temp = tempfile::tempdir().expect("tempdir");
        let default_sock = temp.path().join("run/daemon.sock");
        let default_db = temp.path().join("state/session.db");
        let custom_sock = temp.path().join("custom/custom.sock");
        let config = BootstrapConfig {
            cwd: temp.path().to_path_buf(),
            search_path: None,
            acp_config_path: None,
            agent_bin_env: None,
            agent_args_env: None,
            agent_auth_env: None,
            prefs_db_path: None,
            state_dir: temp.path().join("state"),
            default_db_path: default_db.clone(),
            default_socket_path: default_sock.clone(),
            initial_mode: InitialSessionMode::Agent,
            sandbox: false,
            profile_name: None,
            worktrees_base_dir: None,
            shadow_base_dir: None,
        };

        std::fs::create_dir_all(default_sock.parent().unwrap()).expect("mkdir run");
        seed_stale_unix_socket(&default_sock).await;
        let mut captured_default = None;
        let disp_default = handle_attach_exit_reason_with(
            TuiExitReason::ReloadServer,
            &default_sock,
            false,
            &config,
            |sock, db, _log| {
                captured_default = Some((sock.to_path_buf(), db.to_path_buf()));
                Ok(())
            },
        )
        .await
        .expect("default attach reload server");
        assert_eq!(disp_default, ExitDisposition::Reload);
        assert!(
            !default_sock.exists(),
            "stop_daemon must remove stale default socket"
        );
        assert_eq!(captured_default, Some((default_sock, default_db)));

        std::fs::create_dir_all(custom_sock.parent().unwrap()).expect("mkdir custom");
        seed_stale_unix_socket(&custom_sock).await;
        let mut captured_custom = None;
        let disp_custom = handle_attach_exit_reason_with(
            TuiExitReason::ReloadServer,
            &custom_sock,
            true,
            &config,
            |sock, db, _log| {
                captured_custom = Some((sock.to_path_buf(), db.to_path_buf()));
                Ok(())
            },
        )
        .await
        .expect("custom attach reload server");
        assert_eq!(disp_custom, ExitDisposition::Reload);
        assert!(
            !custom_sock.exists(),
            "stop_daemon must remove stale custom socket"
        );
        assert_eq!(
            captured_custom,
            Some((custom_sock, temp.path().join("custom/session.db")))
        );
    }
}
