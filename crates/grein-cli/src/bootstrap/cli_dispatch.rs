use std::io::{self, IsTerminal};
use std::sync::Arc;

use grein_core::port::outbound::PreferenceRepository;

use super::exec_reload::{
    exit_disposition_for, handle_attach_exit_reason_with, in_process_exit_disposition,
    ExitDisposition,
};
use super::registry::FrozenPluginRegistry;
use super::session_runner::{
    resolve_daemon_paths, run_attached_tui_session, run_daemon_session_with_prefs,
    run_in_process_tui,
};
use super::{
    build_doctor_deps, build_engine_for_db_with_options, build_headless_deps,
    build_settings_deps_with_prefs, BootstrapConfig,
};
use crate::args::{
    AttachArgs, Command, DaemonArgs, DaemonCommand, DaemonStatusArgs, KeysArgs, McpArgs,
    ProfileCommand, SettingsCommand, TerminalCommand, ThemeCommand,
};
use crate::daemon::default_daemon_log_path;
use crate::doctor::handle_doctor_with;
use crate::engine::{GreinEngine, UnixSocketEngineClient};
use crate::headless::{
    connect_live_daemon, handle_agents_with, handle_status_with, handle_threads_with,
};
use crate::profiles_cmd::handle_profile;
use crate::settings_cmd::{handle_settings_with, handle_theme_with};
use crate::terminal::cmd::handle_terminal_command;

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
                let sock = config.default_socket_path.clone();
                let db = config.default_db_path.clone();
                let log_path = default_daemon_log_path();
                tokio::task::spawn_blocking(move || {
                    crate::daemon_spawn::ensure_background_daemon_running(&sock, &db, &log_path)
                })
                .await
                .map_err(|e| io::Error::other(format!("daemon spawn task failed: {e}")))??;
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
                    let (socket_path, _) = resolve_daemon_paths(socket.clone(), db.clone(), config);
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
        Some(Command::Mcp(args)) => {
            dispatch_mcp(args, config, registry, prefs).await?;
        }
    }
    Ok(ExitDisposition::Exit)
}

async fn dispatch_mcp(
    args: McpArgs,
    config: &BootstrapConfig,
    registry: &FrozenPluginRegistry,
    prefs: Arc<dyn PreferenceRepository>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if config.sandbox && args.socket.is_some() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "--sandbox cannot attach `grein mcp` to a persistent daemon socket",
        )
        .into());
    }
    let default_context = crate::mcp::McpDefaultContext::from_env();
    let env_socket = (!config.sandbox)
        .then(|| std::env::var(crate::mcp::ENV_DAEMON_SOCKET).ok())
        .flatten();
    if let Some(socket_path) =
        crate::mcp::resolve_mcp_socket_override(args.socket.as_deref(), env_socket.as_deref())
    {
        let client = UnixSocketEngineClient::connect(&socket_path).await?;
        crate::mcp::serve_mcp_stdio(Arc::new(client), default_context).await?;
        return Ok(());
    }
    let explicit_non_default_db = args
        .db
        .as_deref()
        .is_some_and(|p| p != config.default_db_path.as_path());
    if !config.sandbox && !explicit_non_default_db {
        if let Ok(Some(client)) = connect_live_daemon(&config.default_socket_path).await {
            crate::mcp::serve_mcp_stdio(Arc::new(client), default_context).await?;
            return Ok(());
        }
    }
    let effective_db = if config.sandbox {
        config.default_db_path.clone()
    } else {
        args.db
            .clone()
            .unwrap_or_else(|| config.default_db_path.clone())
    };
    let local_engine = Arc::new(build_engine_for_db_with_options(
        &effective_db,
        config,
        registry,
        prefs,
        args.db.is_some(),
    )?);
    let dyn_engine: Arc<dyn GreinEngine> = Arc::clone(&local_engine) as Arc<dyn GreinEngine>;
    let serve_res = crate::mcp::serve_mcp_stdio(dyn_engine, default_context).await;
    local_engine.shutdown().await;
    serve_res?;
    Ok(())
}
