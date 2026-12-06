use std::ffi::{OsStr, OsString};
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use grein_core::model::ThreadKind;
use grein_core::port::outbound::PreferenceRepository;
use grein_tui::TuiExitReason;

use super::adapter::{EngineClientPort, InitialSessionMode};
use super::registry::FrozenPluginRegistry;
use super::{
    build_doctor_deps, build_engine_for_db_with_options, build_headless_deps,
    build_settings_deps_with_prefs, run_standalone_tui_session_with_prefs, BootstrapConfig,
};
use crate::args::{
    AttachArgs, Command, DaemonArgs, DaemonCommand, DaemonStatusArgs, KeysArgs, ProfileCommand,
    SettingsCommand, TerminalCommand, ThemeCommand,
};
use crate::daemon::default_daemon_log_path;
use crate::doctor::handle_doctor_with;
use crate::engine::{GreinEngine, UnixSocketEngineClient};
use crate::headless::{handle_agents_with, handle_status_with, handle_threads_with};
use crate::profiles_cmd::handle_profile;
use crate::settings_cmd::{handle_settings_with, handle_theme_with};
use crate::terminal::cmd::handle_terminal_command;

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

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn path_executable_candidates(raw_path: &Path, path_env: &OsStr) -> Vec<PathBuf> {
    std::env::split_paths(path_env)
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(|dir| dir.join(raw_path))
        .collect()
}

pub(crate) fn resolve_reload_executable_with(
    argv0: Option<&OsStr>,
    path_env: Option<&OsStr>,
    current_exe: Option<PathBuf>,
) -> PathBuf {
    if let Some(raw) = argv0.filter(|s| !s.is_empty()) {
        let raw_path = Path::new(raw);
        if has_path_separator(raw) {
            if is_executable_file(raw_path) {
                return raw_path.to_path_buf();
            }
        } else if let Some(paths) = path_env {
            for candidate in path_executable_candidates(raw_path, paths) {
                if is_executable_file(&candidate) {
                    return candidate;
                }
            }
        }
    }

    if let Some(exe) = current_exe {
        let exe_lossy = exe.to_string_lossy();
        if let Some(stripped) = exe_lossy.strip_suffix(" (deleted)") {
            let candidate = PathBuf::from(stripped);
            if is_executable_file(&candidate) {
                return candidate;
            }
        }
        if is_executable_file(&exe) {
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

pub(crate) async fn check_server_version_mismatch(
    client: &UnixSocketEngineClient,
) -> Option<(String, String)> {
    let client_version = env!("CARGO_PKG_VERSION").to_string();
    match client.fetch_server_info().await {
        Ok(info) if info.version != client_version => Some((client_version, info.version)),
        _ => None,
    }
}

pub(crate) async fn focus_workspace_root_if_supported(
    client: &UnixSocketEngineClient,
    cwd: &Path,
    kind: ThreadKind,
    profile_id: Option<&str>,
) -> Option<String> {
    let has_threads = client
        .list_threads()
        .await
        .map(|threads| !threads.is_empty())
        .unwrap_or(false);
    if !has_threads {
        return None;
    }
    client
        .focus_workspace_for_mode_and_profile(cwd, kind, profile_id)
        .await
        .ok()
        .map(|tid| tid.0.to_string())
}

pub(crate) async fn run_attached_tui_session(
    socket_path: &Path,
    config: &BootstrapConfig,
    prefs: Arc<dyn PreferenceRepository>,
) -> Result<TuiExitReason, Box<dyn std::error::Error + Send + Sync>> {
    let transport = Arc::new(UnixSocketEngineClient::connect(socket_path).await?);
    let mismatch = check_server_version_mismatch(&transport).await;
    let target_kind = match config.initial_mode {
        InitialSessionMode::Agent => ThreadKind::Agent,
        InitialSessionMode::Terminal => ThreadKind::Terminal,
    };
    let profile_id = config.profile_name.as_deref();
    let focused_id = if config.initial_mode == InitialSessionMode::Agent || profile_id.is_some() {
        match transport
            .focus_workspace_for_mode_and_profile(&config.cwd, target_kind, profile_id)
            .await
        {
            Ok(tid) => Some(tid.0.to_string()),
            Err(err) if profile_id.is_some() => return Err(Box::new(err)),
            Err(_) => None,
        }
    } else {
        focus_workspace_root_if_supported(&transport, &config.cwd, target_kind, None).await
    };

    let tui_prefs = Arc::clone(&prefs);
    let port = Arc::new(
        EngineClientPort::new_with_mode_and_prefs(transport, config.initial_mode, prefs)
            .with_initial_active_thread_id(focused_id)
            .with_initial_cwd(Some(config.cwd.to_string_lossy().into_owned())),
    );
    let services = grein_tui::TuiServices::default()
        .with_terminal(grein_tui::terminal::providers::default_adapter(
            &grein_tui::terminal::TerminalEnv::from_env(),
        ))
        .with_sandbox_mode(config.sandbox)
        .with_attached_to_daemon(true)
        .with_server_version_mismatch(mismatch)
        .with_preference_repo(tui_prefs);
    let reason = grein_tui::run_with_engine_and_services_exit(port, services).await?;
    Ok(reason)
}

pub(super) fn resolve_daemon_paths(
    socket: Option<PathBuf>,
    db: Option<PathBuf>,
    config: &BootstrapConfig,
) -> (PathBuf, PathBuf) {
    match (socket, db) {
        (Some(explicit_socket), Some(explicit_db)) => (explicit_socket, explicit_db),
        (Some(explicit_socket), None) => {
            let db_path = explicit_socket
                .parent()
                .map(|p| p.join("session.db"))
                .unwrap_or_else(|| config.default_db_path.clone());
            (explicit_socket, db_path)
        }
        (None, Some(explicit_db)) => (config.default_socket_path.clone(), explicit_db),
        (None, None) => (
            config.default_socket_path.clone(),
            config.default_db_path.clone(),
        ),
    }
}

#[cfg(test)]
pub(super) async fn run_daemon_session<S>(
    socket: Option<PathBuf>,
    config: &BootstrapConfig,
    registry: &FrozenPluginRegistry,
    shutdown_signal: S,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>>
where
    S: std::future::Future<Output = ()>,
{
    let prefs = super::build_prefs_repository(config);
    run_daemon_session_with_prefs(socket, None, config, registry, prefs, shutdown_signal).await
}

pub(super) async fn run_daemon_session_with_prefs<S>(
    socket: Option<PathBuf>,
    db: Option<PathBuf>,
    config: &BootstrapConfig,
    registry: &FrozenPluginRegistry,
    prefs: Arc<dyn PreferenceRepository>,
    shutdown_signal: S,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>>
where
    S: std::future::Future<Output = ()>,
{
    let explicit_db = db.is_some();
    let (socket_path, db_path) = resolve_daemon_paths(socket, db, config);
    crate::daemon::prepare_daemon_socket(&socket_path)?;
    let engine = Arc::new(build_engine_for_db_with_options(
        &db_path,
        config,
        registry,
        prefs,
        explicit_db,
    )?);
    let dyn_engine: Arc<dyn GreinEngine> = Arc::clone(&engine) as Arc<dyn GreinEngine>;
    crate::daemon::run_daemon_with_engine_until(
        socket_path,
        dyn_engine,
        shutdown_signal,
        || async move {
            engine.shutdown().await;
        },
    )
    .await
}

fn exit_disposition_for(reason: TuiExitReason, socket_path: &Path) -> ExitDisposition {
    match reason {
        TuiExitReason::Quit => ExitDisposition::Exit,
        TuiExitReason::Reload => ExitDisposition::Reload,
        TuiExitReason::ReloadServer => ExitDisposition::ReloadServer {
            socket_path: socket_path.to_path_buf(),
        },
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

async fn handle_attach_exit_reason_with<F>(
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

pub(super) fn in_process_exit_disposition(reason: TuiExitReason) -> ExitDisposition {
    match reason {
        TuiExitReason::Quit => ExitDisposition::Exit,
        TuiExitReason::Reload | TuiExitReason::ReloadServer => ExitDisposition::Reload,
    }
}

async fn run_in_process_tui(
    config: &BootstrapConfig,
    registry: &FrozenPluginRegistry,
    prefs: Arc<dyn PreferenceRepository>,
) -> Result<TuiExitReason, Box<dyn std::error::Error + Send + Sync>> {
    if std::io::stdout().is_terminal() {
        let sandbox = config.sandbox;
        let tui_prefs = Arc::clone(&prefs);
        let reason_slot = Arc::new(std::sync::Mutex::new(TuiExitReason::Quit));
        let reason_out = Arc::clone(&reason_slot);
        run_standalone_tui_session_with_prefs(config, registry, prefs, |port| async move {
            let services = grein_tui::TuiServices::default()
                .with_terminal(grein_tui::terminal::providers::default_adapter(
                    &grein_tui::terminal::TerminalEnv::from_env(),
                ))
                .with_sandbox_mode(sandbox)
                .with_attached_to_daemon(false)
                .with_preference_repo(tui_prefs);
            let reason = grein_tui::run_with_engine_and_services_exit(port, services).await?;
            *reason_out.lock().unwrap_or_else(|p| p.into_inner()) = reason;
            Ok(())
        })
        .await?;
        let resolved = *reason_slot.lock().unwrap_or_else(|p| p.into_inner());
        return Ok(resolved);
    }
    Ok(TuiExitReason::Quit)
}

pub(super) async fn dispatch_cli(
    command: Option<Command>,
    config: &BootstrapConfig,
    registry: &FrozenPluginRegistry,
    prefs: Arc<dyn PreferenceRepository>,
) -> Result<ExitDisposition, Box<dyn std::error::Error + Send + Sync>> {
    let sandbox = config.sandbox;
    let sandbox_prefs = sandbox.then(|| Arc::clone(&prefs));
    match command {
        None => {
            if !config.sandbox && std::io::stdout().is_terminal() {
                let log_path = default_daemon_log_path();
                crate::daemon_spawn::ensure_background_daemon_running(
                    &config.default_socket_path,
                    &config.default_db_path,
                    &log_path,
                )?;
                let reason =
                    run_attached_tui_session(&config.default_socket_path, config, prefs).await?;
                return Ok(exit_disposition_for(reason, &config.default_socket_path));
            }
            let reason = run_in_process_tui(config, registry, prefs).await?;
            return Ok(in_process_exit_disposition(reason));
        }
        Some(Command::Daemon(DaemonArgs {
            socket,
            db,
            command,
        })) => {
            if sandbox {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "--sandbox cannot run or manage a persistent daemon",
                )
                .into());
            }
            match command {
                None | Some(DaemonCommand::Start) => {
                    run_daemon_session_with_prefs(
                        socket,
                        db,
                        config,
                        registry,
                        prefs,
                        crate::daemon::daemon_shutdown_signal(),
                    )
                    .await?;
                }
                Some(DaemonCommand::Stop) => {
                    let (socket_path, _) = resolve_daemon_paths(socket, db, config);
                    crate::daemon_ctl::stop_daemon(&socket_path).await?;
                }
                Some(DaemonCommand::Restart) => {
                    let (socket_path, _) =
                        resolve_daemon_paths(socket.clone(), db.clone(), config);
                    crate::daemon_ctl::stop_daemon(&socket_path).await?;
                    run_daemon_session_with_prefs(
                        socket,
                        db,
                        config,
                        registry,
                        prefs,
                        crate::daemon::daemon_shutdown_signal(),
                    )
                    .await?;
                }
                Some(DaemonCommand::Status(DaemonStatusArgs { json })) => {
                    let (socket_path, _) = resolve_daemon_paths(socket, db, config);
                    crate::daemon_ctl::handle_daemon_status(&socket_path, json)?;
                }
            }
        }
        Some(Command::Attach(AttachArgs { socket })) => {
            if sandbox {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "--sandbox cannot attach to a persistent daemon socket",
                )
                .into());
            }
            let explicit_socket = socket.is_some();
            let socket_path = socket.unwrap_or_else(|| config.default_socket_path.clone());
            if std::io::stdout().is_terminal() {
                let reason = run_attached_tui_session(&socket_path, config, prefs).await?;
                return handle_attach_exit_reason_with(
                    reason,
                    &socket_path,
                    explicit_socket,
                    config,
                    crate::daemon_spawn::ensure_background_daemon_running,
                )
                .await;
            }
            let _transport = UnixSocketEngineClient::connect(&socket_path).await?;
        }
        Some(Command::Threads(args)) => {
            let mut effective_args = args;
            if sandbox {
                effective_args.db = None;
            }
            let deps = build_headless_deps(config, registry);
            handle_threads_with(&effective_args, &deps).await?;
        }
        Some(Command::Status(args)) => {
            let mut effective_args = args;
            if sandbox {
                effective_args.db = None;
                effective_args.socket = None;
            }
            let deps = build_headless_deps(config, registry);
            handle_status_with(&effective_args, &deps).await?;
        }
        Some(Command::Agents(args)) => {
            let deps = build_headless_deps(config, registry);
            handle_agents_with(&args, &deps).await?;
        }
        Some(Command::Doctor(args)) => {
            let deps = build_doctor_deps(config, registry);
            handle_doctor_with(&args, &deps)?;
        }
        Some(Command::Keys(KeysArgs { no_enhance, raw })) => {
            grein_tui::run_key_inspector(grein_tui::KeyInspectorOptions {
                enhance_keyboard: !no_enhance,
                raw_bytes: raw,
            })?;
        }
        Some(Command::Terminal(args)) => {
            if sandbox
                && matches!(
                    &args.command,
                    TerminalCommand::Setup(setup) if setup.apply || setup.revert
                )
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "--sandbox cannot modify host terminal config via `terminal setup --apply` or `--revert`",
                )
                .into());
            }
            handle_terminal_command(&args)?;
        }
        Some(Command::Settings(args)) => {
            let read_only = matches!(args.command, SettingsCommand::Export(_));
            let deps = build_settings_deps_with_prefs(config, read_only, sandbox_prefs)?;
            handle_settings_with(&args, &deps)?;
        }
        Some(Command::Theme(args)) => {
            let read_only = matches!(args.command, ThemeCommand::Export(_));
            let deps = build_settings_deps_with_prefs(config, read_only, sandbox_prefs)?;
            handle_theme_with(&args, &deps)?;
        }
        Some(Command::Profile(args)) => {
            let read_only = matches!(
                args.command,
                ProfileCommand::List { .. }
                    | ProfileCommand::Show { .. }
                    | ProfileCommand::Export { .. }
                    | ProfileCommand::Default { name: None }
            );
            let deps = build_settings_deps_with_prefs(config, read_only, sandbox_prefs)?;
            let repo = if read_only {
                deps.read_repo.as_ref()
            } else {
                deps.write_repo.as_deref().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        "preferences database path is unavailable; set GREIN_CONFIG_DB, XDG_CONFIG_HOME, or HOME",
                    )
                })?
            };
            handle_profile(&args, repo).map_err(io::Error::other)?;
        }
    }
    Ok(ExitDisposition::Exit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn write_exec(path: &Path) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("mkdir");
        }
        std::fs::write(path, "#!/bin/sh\nexit 0\n").expect("write exec");
        std::fs::set_permissions(path, PermissionsExt::from_mode(0o755)).expect("chmod");
    }

    #[test]
    fn resolve_reload_executable_searches_path_for_bare_argv0() {
        let temp = tempfile::tempdir().expect("tempdir");
        let dir1 = temp.path().join("bin1");
        let dir2 = temp.path().join("bin2");
        // Directory named `grein` in dir1 must be skipped; non-executable file also skipped.
        std::fs::create_dir_all(dir1.join("grein")).expect("mkdir dir1/grein");
        let non_exec = temp.path().join("bin_noexec/grein");
        std::fs::create_dir_all(non_exec.parent().unwrap()).expect("mkdir noexec");
        std::fs::write(&non_exec, "not exec").expect("write non-exec");
        std::fs::set_permissions(&non_exec, PermissionsExt::from_mode(0o644)).expect("chmod 644");

        let real_bin = dir2.join("grein");
        write_exec(&real_bin);

        let path_env = std::env::join_paths([
            dir1.as_path(),
            non_exec.parent().unwrap(),
            dir2.as_path(),
        ])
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

        let path_with_empty = format!(":{dir_a}::{dir_b}:", dir_a = dir_a.display(), dir_b = dir_b.display());
        let candidates = path_executable_candidates(Path::new("grein"), OsStr::new(&path_with_empty));
        assert_eq!(candidates, vec![dir_a.join("grein"), dir_b.join("grein")]);
        assert!(path_executable_candidates(Path::new("grein"), OsStr::new("")).is_empty());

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
        std::fs::write(&default_sock, "stale").expect("seed stale default sock");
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
        assert!(!default_sock.exists(), "stop_daemon must remove stale default socket");
        assert_eq!(captured_default, Some((default_sock, default_db)));

        std::fs::create_dir_all(custom_sock.parent().unwrap()).expect("mkdir custom");
        std::fs::write(&custom_sock, "stale").expect("seed stale custom sock");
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
        assert!(!custom_sock.exists(), "stop_daemon must remove stale custom socket");
        assert_eq!(
            captured_custom,
            Some((custom_sock, temp.path().join("custom/session.db")))
        );
    }
}
