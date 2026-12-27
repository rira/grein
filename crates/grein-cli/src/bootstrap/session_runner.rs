use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use grein_core::model::ThreadKind;
use grein_core::port::outbound::PreferenceRepository;
use grein_tui::TuiExitReason;

use super::adapter::{EngineClientPort, InitialSessionMode};
use super::registry::FrozenPluginRegistry;
use super::{
    build_engine_for_db_with_options, run_standalone_tui_session_with_prefs, BootstrapConfig,
};
use crate::engine::{GreinEngine, ThreadUseCasePort, UnixSocketEngineClient};
use crate::remote::{RemoteTarget, RemoteTransportPort};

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

pub async fn run_remote_session_with_transport(
    target: &RemoteTarget,
    transport: &dyn RemoteTransportPort,
    config: &BootstrapConfig,
    prefs: Arc<dyn PreferenceRepository>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    run_remote_session_with_transport_and_runner(
        target,
        transport,
        config,
        prefs,
        |port, services| async move {
            grein_tui::run_with_engine_and_services_exit(port, services)
                .await
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)
        },
    )
    .await
}

pub async fn run_remote_session_with_transport_and_runner<F, Fut>(
    target: &RemoteTarget,
    transport: &dyn RemoteTransportPort,
    config: &BootstrapConfig,
    prefs: Arc<dyn PreferenceRepository>,
    mut runner: F,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>>
where
    F: FnMut(Arc<EngineClientPort<Arc<UnixSocketEngineClient>>>, grein_tui::TuiServices) -> Fut,
    Fut: std::future::Future<
        Output = Result<TuiExitReason, Box<dyn std::error::Error + Send + Sync>>,
    >,
{
    let mut signals = RemoteTerminationSignals::install()?;
    let mut tunnel: Option<Box<dyn crate::remote::RemoteTunnelHandle>> = None;

    let result = async {
        let Some(first_tunnel) = signals.select(transport.open_tunnel(target)).await? else {
            return Ok(());
        };
        tunnel = Some(first_tunnel);

        loop {
            let local_sock = tunnel
                .as_ref()
                .expect("tunnel initialized")
                .local_socket_path()
                .to_path_buf();
            let tui_res = signals
                .select(run_remote_tui_session_with_runner(
                    &local_sock,
                    target,
                    config,
                    Arc::clone(&prefs),
                    tunnel.as_mut().expect("tunnel initialized").as_mut(),
                    &mut runner,
                ))
                .await?;
            match tui_res {
                None | Some(TuiExitReason::Quit) | Some(TuiExitReason::ReloadServer) => break,
                Some(TuiExitReason::Reload) => {
                    let alive = tunnel.as_mut().map(|t| t.is_alive()).unwrap_or(false);
                    if !alive {
                        if let Some(mut old) = tunnel.take() {
                            old.shutdown().await;
                        }
                        let Some(next_tunnel) =
                            signals.select(transport.open_tunnel(target)).await?
                        else {
                            break;
                        };
                        tunnel = Some(next_tunnel);
                    }
                }
            }
        }
        Ok(())
    }
    .await;

    if let Some(mut active) = tunnel.take() {
        active.shutdown().await;
    }
    result
}

#[cfg(unix)]
struct RemoteTerminationSignals {
    sigterm: tokio::signal::unix::Signal,
    sighup: tokio::signal::unix::Signal,
}

#[cfg(unix)]
impl RemoteTerminationSignals {
    fn install() -> std::io::Result<Self> {
        use tokio::signal::unix::{signal, SignalKind};
        Ok(Self {
            sigterm: signal(SignalKind::terminate())?,
            sighup: signal(SignalKind::hangup())?,
        })
    }

    async fn select<Fut, T, E>(&mut self, fut: Fut) -> Result<Option<T>, E>
    where
        Fut: std::future::Future<Output = Result<T, E>>,
    {
        tokio::select! {
            res = fut => res.map(Some),
            _ = self.sigterm.recv() => Ok(None),
            _ = self.sighup.recv() => Ok(None),
        }
    }
}

#[cfg(not(unix))]
struct RemoteTerminationSignals;

#[cfg(not(unix))]
impl RemoteTerminationSignals {
    fn install() -> std::io::Result<Self> {
        Ok(Self)
    }

    async fn select<Fut, T, E>(&mut self, fut: Fut) -> Result<Option<T>, E>
    where
        Fut: std::future::Future<Output = Result<T, E>>,
    {
        fut.await.map(Some)
    }
}

async fn connect_remote_socket_with_retry(
    socket_path: &Path,
    tunnel: &mut dyn crate::remote::RemoteTunnelHandle,
) -> Result<UnixSocketEngineClient, Box<dyn std::error::Error + Send + Sync>> {
    let mut last_err = None;
    for attempt in 0..20 {
        match UnixSocketEngineClient::connect(socket_path).await {
            Ok(client) => return Ok(client),
            Err(err) => {
                let retryable = matches!(
                    &err,
                    crate::engine::EngineError::Transport(msg)
                        if {
                            let lower = msg.to_ascii_lowercase();
                            lower.contains("connection refused")
                                || lower.contains("no such file")
                                || lower.contains("not found")
                        }
                );
                if !retryable || !tunnel.is_alive() || attempt == 19 {
                    return Err(Box::new(err));
                }
                last_err = Some(err);
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        }
    }
    Err(Box::new(last_err.expect("last_err recorded")))
}

async fn run_remote_tui_session_with_runner<F, Fut>(
    socket_path: &Path,
    target: &RemoteTarget,
    config: &BootstrapConfig,
    prefs: Arc<dyn PreferenceRepository>,
    tunnel: &mut dyn crate::remote::RemoteTunnelHandle,
    runner: &mut F,
) -> Result<TuiExitReason, Box<dyn std::error::Error + Send + Sync>>
where
    F: FnMut(Arc<EngineClientPort<Arc<UnixSocketEngineClient>>>, grein_tui::TuiServices) -> Fut,
    Fut: std::future::Future<
        Output = Result<TuiExitReason, Box<dyn std::error::Error + Send + Sync>>,
    >,
{
    let remote_host = target.host();
    let connect_err_msg = |err: &dyn std::fmt::Display| {
        if let Some(remote_sock) = target.remote_socket() {
            format!(
                "Failed to connect to remote daemon socket '{}' on {remote_host}: {err}. Ensure the daemon is running with: grein daemon start",
                remote_sock.display()
            )
        } else {
            format!(
                "Failed to connect to remote daemon on {remote_host}: {err}. Ensure the daemon is running with: grein daemon start"
            )
        }
    };

    let transport = Arc::new(
        connect_remote_socket_with_retry(socket_path, tunnel)
            .await
            .map_err(|err| {
                Box::new(std::io::Error::new(
                    std::io::ErrorKind::ConnectionRefused,
                    connect_err_msg(&err),
                )) as Box<dyn std::error::Error + Send + Sync>
            })?,
    );
    let server_info = transport.fetch_server_info().await.map_err(|err| {
        Box::new(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            connect_err_msg(&err),
        )) as Box<dyn std::error::Error + Send + Sync>
    })?;
    let mismatch = version_mismatch_from_version(&server_info.version);
    let tui_prefs = Arc::clone(&prefs);
    let port = Arc::new(EngineClientPort::new_with_mode_and_prefs(
        transport,
        config.initial_mode,
        prefs,
    ));
    let services = grein_tui::TuiServices::default()
        .with_terminal(grein_tui::terminal::providers::default_adapter(
            &grein_tui::terminal::TerminalEnv::from_env(),
        ))
        .with_sandbox_mode(false)
        .with_attached_to_daemon(true)
        .with_remote_host(Some(remote_host.to_string()))
        .with_server_version_mismatch(mismatch)
        .with_preference_repo(tui_prefs);
    runner(port, services).await
}

fn version_mismatch_from_version(server_version: &str) -> Option<(String, String)> {
    let client = env!("CARGO_PKG_VERSION");
    (server_version != client).then(|| (client.to_string(), server_version.to_string()))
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
    let prefs = super::build_prefs_repository(config)?;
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

pub(super) async fn run_in_process_tui(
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
