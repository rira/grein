pub mod adapter;
pub mod launch_menu;
pub mod plugins;
pub mod policy;
pub mod profile_runtime;
pub mod registry;
pub mod reload;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use grein_acp::{PermissionPolicyPort, PolicyGate, StdioAgentDriverFactory};
use grein_core::port::outbound::{PreferenceRepository, SessionRepository};
use grein_core::prefs::{default_prefs_db_path, JsonSettingsCodec, TomlSettingsCodec, UserPrefsStore};
use grein_core::storage::sqlite::SqliteStorage;
use grein_workspace::port::{GitCliInspector, GitWorktreeDriver, PtyShellExecutor, UnixPtySpawner};

use crate::args::Cli;
use crate::daemon::{default_db_path, default_socket_path, default_state_dir};
use crate::discovery::{discover_acp_agents, resolve_agents_configuration, AcpAgent, AcpAgentKind};
use crate::doctor::DoctorDeps;
use crate::engine::{
    EngineDependencies, EngineError, GreinEngine, InProcessEngine, RegisteredAgentProvider,
    ThreadUseCasePort,
};
use crate::headless::HeadlessDeps;
use crate::sandbox_prefs::{SandboxPreferenceRepository, SandboxTempDir};
use crate::settings_cmd::SettingsDeps;
use crate::subagent_watch::{NoopSubagentObserver, SubagentObserverPort};

use adapter::{EngineClientPort, InitialSessionMode, LazyPrefsRepository};
use plugins::{
    AgyAgentPlugin, ClaudeAgentPlugin, CustomAcpAgentPlugin, GitWorktreePlugin, ShadowCopyPlugin,
};
use registry::{FrozenPluginRegistry, PluginRegistryBuilder, RegistryError};
use reload::{dispatch_cli, exec_reload_process, ExitDisposition};

#[derive(Debug, Clone)]
pub struct BootstrapConfig {
    pub cwd: PathBuf,
    pub search_path: Option<String>,
    pub acp_config_path: Option<PathBuf>,
    pub agent_bin_env: Option<String>,
    pub agent_args_env: Option<String>,
    pub agent_auth_env: Option<String>,
    pub prefs_db_path: Option<PathBuf>,
    pub state_dir: PathBuf,
    pub default_db_path: PathBuf,
    pub default_socket_path: PathBuf,
    pub initial_mode: InitialSessionMode,
    pub sandbox: bool,
    pub profile_name: Option<String>,
}

impl BootstrapConfig {
    pub fn from_env(initial_mode: InitialSessionMode) -> Self {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let state_dir = default_state_dir();
        let default_db_path = default_db_path();
        let default_socket_path = default_socket_path();
        Self {
            default_db_path,
            default_socket_path,
            cwd,
            search_path: std::env::var("PATH").ok(),
            acp_config_path: None,
            agent_bin_env: std::env::var("GREIN_ACP_BIN").ok(),
            agent_args_env: std::env::var("GREIN_ACP_ARGS").ok(),
            agent_auth_env: std::env::var("GREIN_ACP_AUTH_METHOD").ok(),
            prefs_db_path: default_prefs_db_path(),
            state_dir,
            initial_mode,
            sandbox: false,
            profile_name: None,
        }
    }

    fn acp_explicitly_disabled(&self) -> bool {
        self.agent_bin_env
            .as_deref()
            .is_some_and(|raw| raw.trim().is_empty())
    }

    fn auth_override(&self) -> Option<Option<String>> {
        self.agent_auth_env.as_deref().map(|raw| {
            let trimmed = raw.trim().to_string();
            (!trimmed.is_empty()).then_some(trimmed)
        })
    }
}

pub fn build_registry(config: &BootstrapConfig) -> Result<FrozenPluginRegistry, RegistryError> {
    let mut builder = PluginRegistryBuilder::new();
    builder.register_workspace_plugin(Arc::new(GitWorktreePlugin::new()))?;
    builder.register_workspace_plugin(Arc::new(ShadowCopyPlugin::new()))?;

    let disabled = config.acp_explicitly_disabled();
    let auth_override = config.auth_override();

    if let Some(custom_env) = CustomAcpAgentPlugin::from_env(
        config.agent_bin_env.clone(),
        config.agent_args_env.clone(),
        auth_override.clone().flatten(),
    ) {
        builder.register_agent_plugin(Arc::new(custom_env))?;
    }

    let resolved: Vec<AcpAgent> = if disabled {
        Vec::new()
    } else {
        resolve_agents_configuration(
            config.acp_config_path.as_deref(),
            config.search_path.as_deref(),
        )
        .unwrap_or_else(|_| discover_acp_agents(config.search_path.as_deref()))
    };

    let mut agy_path = None;
    let mut claude_path = None;
    let mut extras = Vec::new();

    for (idx, agent) in resolved.into_iter().enumerate() {
        match agent.kind {
            AcpAgentKind::Agy if agy_path.is_none() => {
                agy_path = Some(agent.executable_path);
            }
            AcpAgentKind::Claude if claude_path.is_none() => {
                claude_path = Some(agent.executable_path);
            }
            _ => extras.push((idx, agent)),
        }
    }

    builder.register_agent_plugin(Arc::new(AgyAgentPlugin::new(
        agy_path,
        auth_override.clone(),
    )))?;
    builder.register_agent_plugin(Arc::new(ClaudeAgentPlugin::new(claude_path, auth_override)))?;

    for (idx, agent) in extras {
        builder.register_agent_plugin(Arc::new(CustomAcpAgentPlugin::from_discovered(idx, agent)))?;
    }

    Ok(builder.freeze())
}

pub fn build_prefs_repository(config: &BootstrapConfig) -> Arc<dyn PreferenceRepository> {
    Arc::new(LazyPrefsRepository::for_path(config.prefs_db_path.clone()))
}

pub fn build_engine_dependencies(
    storage: Arc<dyn SessionRepository>,
    config: &BootstrapConfig,
    registry: &FrozenPluginRegistry,
) -> EngineDependencies {
    build_engine_dependencies_with_prefs(
        storage,
        config,
        registry,
        build_prefs_repository(config),
    )
}

pub fn build_engine_dependencies_with_prefs(
    storage: Arc<dyn SessionRepository>,
    config: &BootstrapConfig,
    registry: &FrozenPluginRegistry,
    prefs: Arc<dyn PreferenceRepository>,
) -> EngineDependencies {
    let ws_plugin = registry.select_workspace_plugin(&config.cwd);
    let workspace = ws_plugin
        .map(|p| p.workspace_isolator())
        .unwrap_or_else(|| Arc::new(GitWorktreeDriver::new()));
    let git_inspector = ws_plugin
        .map(|p| p.git_inspector())
        .unwrap_or_else(|| Arc::new(GitCliInspector::new()));

    let active_agent = if config.acp_explicitly_disabled() {
        None
    } else {
        registry.active_agent()
    };

    let (agent_factory, acp_config, subagent_observer) = match active_agent {
        Some(agent) => (
            agent.driver_factory(),
            agent.acp_backend_config(&config.cwd),
            agent.subagent_observer(),
        ),
        None => (
            Arc::new(StdioAgentDriverFactory::new()) as Arc<dyn grein_acp::AgentDriverFactory>,
            None,
            Arc::new(NoopSubagentObserver::new()) as Arc<dyn SubagentObserverPort>,
        ),
    };

    let providers: Vec<RegisteredAgentProvider> = registry
        .agent_plugins()
        .iter()
        .map(|agent| {
            let cfg_opt = if config.acp_explicitly_disabled() {
                None
            } else {
                agent.acp_backend_config(&config.cwd)
            };
            let available =
                !config.acp_explicitly_disabled() && agent.is_available() && cfg_opt.is_some();
            let executable = if config.acp_explicitly_disabled() {
                None
            } else {
                cfg_opt.as_ref().map(|c| c.command.clone()).or_else(|| {
                    agent
                        .executable_path()
                        .map(|p| p.to_string_lossy().into_owned())
                })
            };
            RegisteredAgentProvider {
                id: agent.short_name(),
                plugin_id: agent.id().to_string(),
                display_name: agent.display_name(),
                kind: agent.kind().label().to_string(),
                available,
                executable,
                args: cfg_opt.as_ref().map(|c| c.args.clone()).unwrap_or_default(),
                auth_method: cfg_opt.and_then(|c| c.auth_method),
                install_hint: agent.install_hint(),
                driver_factory: agent.driver_factory(),
                subagent_observer: agent.subagent_observer(),
            }
        })
        .collect();

    let policy_mode = prefs
        .tool_approval_policy()
        .unwrap_or_else(|_| "safe".to_string());
    let runtime_policy = policy::build_runtime_policy(&policy_mode, &config.cwd);
    let policy_gate: Arc<dyn PermissionPolicyPort> = Arc::new(PolicyGate::new(runtime_policy));

    EngineDependencies {
        storage,
        agent_factory,
        policy: Some(policy_gate),
        pty_spawner: Arc::new(UnixPtySpawner::new()),
        workspace,
        git_inspector,
        shell: Arc::new(PtyShellExecutor::new()),
        subagent_observer,
        cwd: config.cwd.clone(),
        acp_config,
        providers,
        prefs: Some(prefs),
        container_runtime: Some(Arc::new(grein_workspace::PodmanCliRuntime::new())),
        profile_name: config.profile_name.clone(),
    }
}

pub fn build_engine_for_db(
    db_path: &Path,
    config: &BootstrapConfig,
    registry: &FrozenPluginRegistry,
) -> Result<InProcessEngine, EngineError> {
    build_engine_for_db_with_prefs(db_path, config, registry, build_prefs_repository(config))
}

pub fn build_engine_for_db_with_prefs(
    db_path: &Path,
    config: &BootstrapConfig,
    registry: &FrozenPluginRegistry,
    prefs: Arc<dyn PreferenceRepository>,
) -> Result<InProcessEngine, EngineError> {
    build_engine_for_db_with_options(db_path, config, registry, prefs, false)
}

pub(super) fn build_engine_for_db_with_options(
    db_path: &Path,
    config: &BootstrapConfig,
    registry: &FrozenPluginRegistry,
    prefs: Arc<dyn PreferenceRepository>,
    explicit_db: bool,
) -> Result<InProcessEngine, EngineError> {
    if let Some(parent) = db_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| EngineError::Storage(e.to_string()))?;
        }
    }
    let storage =
        SqliteStorage::open(db_path).map_err(|e| EngineError::Storage(e.to_string()))?;
    if !config.sandbox && !explicit_db && db_path == grein_core::paths::global_session_db_path() {
        crate::daemon_spawn::migrate_legacy_workspaces_into_global_db(&storage, &config.cwd);
    }
    let engine = InProcessEngine::with_dependencies(build_engine_dependencies_with_prefs(
        Arc::new(storage),
        config,
        registry,
        prefs,
    ))?;
    engine.set_state_dir(config.state_dir.clone());
    if !config.sandbox && !explicit_db && db_path == grein_core::paths::global_session_db_path() {
        engine.set_allow_legacy_migration(true);
    }
    Ok(engine)
}

pub fn build_in_memory_engine(
    config: &BootstrapConfig,
    registry: &FrozenPluginRegistry,
) -> Result<Arc<dyn GreinEngine>, EngineError> {
    let storage =
        SqliteStorage::in_memory().map_err(|e| EngineError::Storage(e.to_string()))?;
    let engine = InProcessEngine::with_dependencies(build_engine_dependencies(
        Arc::new(storage),
        config,
        registry,
    ))?;
    engine.set_state_dir(config.state_dir.clone());
    Ok(Arc::new(engine))
}

pub fn build_doctor_deps(config: &BootstrapConfig, registry: &FrozenPluginRegistry) -> DoctorDeps {
    let discovered = registry.discovered_agents();
    let cfg_path = config.acp_config_path.clone();
    let search_path = config.search_path.clone();
    DoctorDeps {
        cwd: config.cwd.clone(),
        state_dir: config.state_dir.clone(),
        default_db_path: config.default_db_path.clone(),
        default_socket_path: config.default_socket_path.clone(),
        prefs_db_path: config.prefs_db_path.clone(),
        session_db_probe: Arc::new(|path| {
            SqliteStorage::open(path)
                .map(|_| ())
                .map_err(|e| e.to_string())
        }),
        prefs_db_probe: Arc::new(|path| {
            UserPrefsStore::open(path)
                .map(|_| ())
                .map_err(|e| e.to_string())
        }),
        agent_discoverer: Arc::new(move || match cfg_path.as_deref() {
            Some(path) => resolve_agents_configuration(Some(path), search_path.as_deref()),
            None => Ok(discovered.clone()),
        }),
    }
}

pub fn build_headless_deps(
    config: &BootstrapConfig,
    registry: &FrozenPluginRegistry,
) -> HeadlessDeps {
    let ws_plugin = registry.select_workspace_plugin(&config.cwd);
    let workspace = ws_plugin
        .map(|p| p.workspace_isolator())
        .unwrap_or_else(|| Arc::new(GitWorktreeDriver::new()));
    let git_inspector = ws_plugin
        .map(|p| p.git_inspector())
        .unwrap_or_else(|| Arc::new(GitCliInspector::new()));
    let search_path = config.search_path.clone();

    HeadlessDeps {
        cwd: config.cwd.clone(),
        state_dir: config.state_dir.clone(),
        default_db_path: config.default_db_path.clone(),
        default_socket_path: config.default_socket_path.clone(),
        open_thread_engine: Arc::new(move |db_path, cwd| {
            let storage = SqliteStorage::open(db_path)
                .map_err(|e| EngineError::Storage(e.to_string()))?;
            let policy_gate: Arc<dyn PermissionPolicyPort> =
                Arc::new(PolicyGate::new(policy::build_runtime_policy("safe", cwd)));
            let deps = EngineDependencies {
                storage: Arc::new(storage),
                agent_factory: Arc::new(StdioAgentDriverFactory::new()),
                policy: Some(policy_gate),
                pty_spawner: Arc::new(UnixPtySpawner::new()),
                workspace: Arc::clone(&workspace),
                git_inspector: Arc::clone(&git_inspector),
                shell: Arc::new(PtyShellExecutor::new()),
                subagent_observer: Arc::new(NoopSubagentObserver::new()),
                cwd: cwd.to_path_buf(),
                acp_config: None,
                providers: Vec::new(),
                prefs: None,
                container_runtime: None,
                profile_name: None,
            };
            let engine = InProcessEngine::with_dependencies(deps)?;
            Ok(Arc::new(engine) as Arc<dyn ThreadUseCasePort>)
        }),
        resolve_agents: Arc::new(move |cfg| resolve_agents_configuration(cfg, search_path.as_deref())),
    }
}

pub fn build_settings_deps(
    config: &BootstrapConfig,
    read_only: bool,
) -> Result<SettingsDeps, Box<dyn std::error::Error + Send + Sync>> {
    build_settings_deps_with_prefs(config, read_only, None)
}

pub(super) fn build_settings_deps_with_prefs(
    config: &BootstrapConfig,
    read_only: bool,
    sandbox_prefs: Option<Arc<dyn PreferenceRepository>>,
) -> Result<SettingsDeps, Box<dyn std::error::Error + Send + Sync>> {
    if let Some(repo) = sandbox_prefs {
        let write_repo = if read_only { None } else { Some(Arc::clone(&repo)) };
        return Ok(SettingsDeps {
            read_repo: repo,
            write_repo,
            toml_codec: Arc::new(TomlSettingsCodec),
            json_codec: Arc::new(JsonSettingsCodec),
        });
    }
    let read_repo: Arc<dyn PreferenceRepository> = match config.prefs_db_path.as_deref() {
        Some(path) if path.exists() => Arc::new(UserPrefsStore::open(path)?),
        _ => Arc::new(UserPrefsStore::in_memory()?),
    };
    let write_repo: Option<Arc<dyn PreferenceRepository>> = if read_only {
        None
    } else {
        match config.prefs_db_path.as_deref() {
            Some(path) => Some(Arc::new(UserPrefsStore::open(path)?)),
            None => None,
        }
    };
    Ok(SettingsDeps {
        read_repo,
        write_repo,
        toml_codec: Arc::new(TomlSettingsCodec),
        json_codec: Arc::new(JsonSettingsCodec),
    })
}

#[cfg(test)]
async fn run_standalone_tui_session<F, Fut>(
    config: &BootstrapConfig,
    registry: &FrozenPluginRegistry,
    runner: F,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>>
where
    F: FnOnce(Arc<EngineClientPort<Arc<InProcessEngine>>>) -> Fut,
    Fut: std::future::Future<Output = Result<(), Box<dyn std::error::Error + Send + Sync>>>,
{
    let prefs = build_prefs_repository(config);
    run_standalone_tui_session_with_prefs(config, registry, prefs, runner).await
}

pub(super) async fn run_standalone_tui_session_with_prefs<F, Fut>(
    config: &BootstrapConfig,
    registry: &FrozenPluginRegistry,
    prefs: Arc<dyn PreferenceRepository>,
    runner: F,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>>
where
    F: FnOnce(Arc<EngineClientPort<Arc<InProcessEngine>>>) -> Fut,
    Fut: std::future::Future<Output = Result<(), Box<dyn std::error::Error + Send + Sync>>>,
{
    let engine = Arc::new(build_engine_for_db_with_prefs(
        &config.default_db_path,
        config,
        registry,
        Arc::clone(&prefs),
    )?);
    let target_kind = match config.initial_mode {
        InitialSessionMode::Agent => grein_core::model::ThreadKind::Agent,
        InitialSessionMode::Terminal => grein_core::model::ThreadKind::Terminal,
    };
    let focused_id = if config.initial_mode == InitialSessionMode::Agent
        || config.profile_name.is_some()
        || engine
            .list_threads()
            .await
            .map(|threads| !threads.is_empty())
            .unwrap_or(false)
    {
        ThreadUseCasePort::focus_or_create_workspace_for_mode_and_profile(
            &*engine,
            &config.cwd,
            target_kind,
            config.profile_name.as_deref(),
        )
            .await
            .ok()
            .map(|tid| tid.0.to_string())
    } else {
        None
    };
    let port = Arc::new(
        EngineClientPort::new_with_mode_and_prefs(Arc::clone(&engine), config.initial_mode, prefs)
            .with_initial_active_thread_id(focused_id)
            .with_initial_cwd(Some(config.cwd.to_string_lossy().into_owned())),
    );
    let res = runner(port).await;
    engine.shutdown().await;
    res
}

pub async fn run_cli(cli: Cli) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let Some(plan) = launch_menu::resolve_launch_plan(&cli)? else {
        return Ok(());
    };
    let _sandbox_guard = if plan.sandbox {
        Some(SandboxTempDir::create()?)
    } else {
        None
    };

    let mut config = BootstrapConfig::from_env(plan.initial_mode);
    config.profile_name = plan.profile_name;
    config.sandbox = plan.sandbox;
    let prefs: Arc<dyn PreferenceRepository> = if let Some(ref sb) = _sandbox_guard {
        config.state_dir = sb.path().join("state");
        config.default_db_path = config.state_dir.join("session.db");
        config.default_socket_path = sb.path().join("daemon.sock");
        Arc::new(SandboxPreferenceRepository::from_path(
            config.prefs_db_path.as_deref(),
        )?)
    } else {
        build_prefs_repository(&config)
    };

    let registry = build_registry(&config)?;
    registry.start_all().await?;

    let run_res = dispatch_cli(cli.command, &config, &registry, prefs).await;
    let shutdown_res = registry.shutdown_all().await;

    let disposition = run_res?;
    shutdown_res?;

    match disposition {
        ExitDisposition::Exit => Ok(()),
        ExitDisposition::Reload => {
            let mut args = std::env::args_os();
            let argv0 = args.next();
            let raw_tail: Vec<OsString> = args.collect();
            let tail = launch_menu::build_reload_tail_args(
                &raw_tail,
                config.profile_name.as_deref(),
            );
            let err = exec_reload_process(argv0.as_deref(), &tail);
            Err(Box::new(err))
        }
        ExitDisposition::ReloadServer { socket_path } => {
            crate::daemon_ctl::stop_daemon(&socket_path).await?;
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            let mut args = std::env::args_os();
            let argv0 = args.next();
            let raw_tail: Vec<OsString> = args.collect();
            let tail = launch_menu::build_reload_tail_args(
                &raw_tail,
                config.profile_name.as_deref(),
            );
            let err = exec_reload_process(argv0.as_deref(), &tail);
            Err(Box::new(err))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::args::{
        AttachArgs, Command, DaemonArgs, SettingsCommand, SettingsExportArgs, StatusArgs,
        ThreadsArgs,
    };
    use crate::doctor::collect_doctor_report_with;
    use crate::engine::UnixSocketEngineClient;
    use crate::headless::{collect_status_output_with, collect_threads_output_with};
    use crate::settings_cmd::handle_settings_with;
    use crate::standalone::spawn_standalone_pair_with_engine;
    use reload::{resolve_daemon_paths, run_daemon_session};

    #[tokio::test]
    async fn bootstrap_composes_registry_dependencies_and_command_adapters() {
        let temp = tempfile::tempdir().expect("tempdir");
        let prefs_db = temp.path().join("prefs.db");
        let db_path = temp.path().join("session.db");
        let bin_dir = temp.path().join("bin");
        std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
        let fake_agy = bin_dir.join("agy");
        std::fs::write(&fake_agy, "#!/bin/sh\n").expect("write fake agy");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&fake_agy).expect("meta").permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&fake_agy, perms).expect("chmod");
        }

        let config = BootstrapConfig {
            cwd: temp.path().to_path_buf(),
            search_path: Some(bin_dir.to_string_lossy().into_owned()),
            acp_config_path: None,
            agent_bin_env: None,
            agent_args_env: None,
            agent_auth_env: None,
            prefs_db_path: Some(prefs_db.clone()),
            state_dir: temp.path().join("state"),
            default_db_path: db_path.clone(),
            default_socket_path: temp.path().join("daemon.sock"),
            initial_mode: InitialSessionMode::Terminal,
            sandbox: false,
            profile_name: None,
        };

        let registry = build_registry(&config).expect("build_registry");
        assert!(registry.plugin_ids().contains(&"agent.agy"));
        assert!(registry.plugin_ids().contains(&"agent.claude"));
        assert!(registry.plugin_ids().contains(&"workspace.git_worktree"));
        assert!(registry.plugin_ids().contains(&"workspace.shadow_copy"));
        assert_eq!(
            registry.select_workspace_plugin(&config.cwd).map(|p| p.isolation_mode()),
            Some("shadow_copy")
        );
        assert_eq!(registry.active_agent().map(|p| p.kind()), Some(AcpAgentKind::Agy));

        registry.start_all().await.expect("start_all");

        let engine = Arc::new(build_engine_for_db(&db_path, &config, &registry).expect("engine"));
        engine.ensure_main_thread().await.expect("ensure main");

        let headless_deps = build_headless_deps(&config, &registry);
        let threads = collect_threads_output_with(
            &ThreadsArgs {
                json: true,
                db: Some(db_path.clone()),
            },
            &headless_deps,
        )
        .await
        .expect("threads");
        assert_eq!(threads.len(), 2);
        let status = collect_status_output_with(
            &StatusArgs {
                json: true,
                socket: None,
                db: Some(db_path.clone()),
            },
            &headless_deps,
        )
        .await;
        assert_eq!(status.thread_count, 2);

        let doctor_deps = build_doctor_deps(&config, &registry);
        let report = collect_doctor_report_with(&doctor_deps);
        assert!(report
            .checks
            .iter()
            .any(|c| c.name == "acp_agents" && c.detail.contains("agy")));

        let settings_deps = build_settings_deps(&config, true).expect("settings deps");
        handle_settings_with(
            &crate::args::SettingsArgs {
                command: SettingsCommand::Export(SettingsExportArgs::default()),
            },
            &settings_deps,
        )
        .expect("settings export");

        let standalone_engine = build_in_memory_engine(&config, &registry).expect("in_memory");
        let (mut client, shutdown_tx, handle) =
            spawn_standalone_pair_with_engine(standalone_engine);
        client.ping().await.expect("standalone ping");
        let _ = shutdown_tx.send(());
        handle.await.unwrap().expect("standalone exit");

        registry.shutdown_all().await.expect("shutdown_all");
    }

    #[test]
    fn resolve_daemon_paths_decouples_defaults_and_preserves_explicit_socket_isolation() {
        let temp = tempfile::tempdir().expect("tempdir");
        let default_db = temp.path().join("xdg-state/session.db");
        let default_socket = temp.path().join("xdg-runtime/daemon.sock");
        let config = BootstrapConfig {
            cwd: temp.path().to_path_buf(),
            search_path: None,
            acp_config_path: None,
            agent_bin_env: None,
            agent_args_env: None,
            agent_auth_env: None,
            prefs_db_path: None,
            state_dir: temp.path().join("xdg-state"),
            default_db_path: default_db.clone(),
            default_socket_path: default_socket.clone(),
            initial_mode: InitialSessionMode::Terminal,
            sandbox: false,
            profile_name: None,
        };

        assert_eq!(
            resolve_daemon_paths(None, None, &config),
            (default_socket.clone(), default_db)
        );

        let explicit_sock = temp.path().join("custom/daemon.sock");
        assert_eq!(
            resolve_daemon_paths(Some(explicit_sock.clone()), None, &config),
            (explicit_sock.clone(), temp.path().join("custom/session.db"))
        );

        let explicit_db = temp.path().join("custom/override.db");
        assert_eq!(
            resolve_daemon_paths(Some(explicit_sock.clone()), Some(explicit_db.clone()), &config),
            (explicit_sock, explicit_db.clone())
        );
        assert_eq!(
            resolve_daemon_paths(None, Some(explicit_db.clone()), &config),
            (default_socket, explicit_db)
        );
    }

    #[tokio::test]
    async fn sandbox_rejects_daemon_and_attach_subcommands() {
        let temp = tempfile::tempdir().expect("tempdir");
        let mut config = BootstrapConfig::from_env(InitialSessionMode::Terminal);
        config.cwd = temp.path().to_path_buf();
        config.state_dir = temp.path().join("state");
        config.default_db_path = config.state_dir.join("session.db");
        config.default_socket_path = temp.path().join("daemon.sock");
        config.sandbox = true;

        let registry = build_registry(&config).expect("registry");
        let prefs: Arc<dyn PreferenceRepository> =
            Arc::new(UserPrefsStore::in_memory().expect("in_memory prefs"));

        let daemon_err = dispatch_cli(
            Some(Command::Daemon(DaemonArgs::default())),
            &config,
            &registry,
            Arc::clone(&prefs),
        )
        .await
        .expect_err("sandbox daemon must fail");
        assert!(daemon_err.to_string().contains("--sandbox"));

        let attach_err = dispatch_cli(
            Some(Command::Attach(AttachArgs::default())),
            &config,
            &registry,
            prefs,
        )
        .await
        .expect_err("sandbox attach must fail");
        assert!(attach_err.to_string().contains("--sandbox"));
    }

    #[test]
    fn bootstrap_config_from_env_uses_global_paths() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _xdg = crate::test_env::isolate_xdg_blocking(temp.path());

        let config = BootstrapConfig::from_env(InitialSessionMode::Terminal);
        assert_eq!(config.state_dir, grein_core::paths::global_state_dir());
        assert_eq!(
            config.default_db_path,
            grein_core::paths::global_session_db_path()
        );
        assert_eq!(
            config.default_socket_path,
            grein_core::paths::global_daemon_socket_path()
        );
        assert!(!config.sandbox);
    }

    #[tokio::test]
    async fn standalone_and_daemon_sessions_await_engine_shutdown_on_exit() {
        use grein_tui::engine_port::TuiEnginePort;
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().expect("tempdir");
        let marker_standalone = temp.path().join("acp_stopped_standalone.txt");
        let marker_daemon = temp.path().join("acp_stopped_daemon.txt");

        let write_acp_script = |script_path: &Path, marker: &Path| {
            let script = format!(
                r#"#!/bin/sh
while IFS= read -r line; do
    rest=${{line#*\"id\":}}; id=${{rest%%,*}}; id=${{id%%\}}*}}
    case "$line" in
        *'"method":"initialize"'*)
            printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":1,"agentInfo":{{"name":"spy","version":"1.0"}},"authMethods":[],"agentCapabilities":{{}}}}}}\n' "$id"
            ;;
        *'"method":"session/new"'*)
            printf '{{"jsonrpc":"2.0","id":%s,"result":{{"sessionId":"sess-spy"}}}}\n' "$id"
            ;;
        *'"method":"session/prompt"'*)
            printf '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"sess-spy","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"ok"}}}}}}}}\n'
            printf '{{"jsonrpc":"2.0","id":%s,"result":{{"stopReason":"end_turn"}}}}\n' "$id"
            ;;
    esac
done
printf "EOF\n" > "{}"
"#,
                marker.display()
            );
            std::fs::write(script_path, script).expect("write script");
            let mut perms = std::fs::metadata(script_path).expect("meta").permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(script_path, perms).expect("chmod");
        };

        let script_standalone = temp.path().join("acp_standalone.sh");
        let script_daemon = temp.path().join("acp_daemon.sh");
        write_acp_script(&script_standalone, &marker_standalone);
        write_acp_script(&script_daemon, &marker_daemon);

        let config_standalone = BootstrapConfig {
            cwd: temp.path().to_path_buf(),
            search_path: None,
            acp_config_path: None,
            agent_bin_env: Some(script_standalone.to_string_lossy().into_owned()),
            agent_args_env: None,
            agent_auth_env: None,
            prefs_db_path: None,
            state_dir: temp.path().join("state_s"),
            default_db_path: temp.path().join("standalone.db"),
            default_socket_path: temp.path().join("standalone.sock"),
            initial_mode: InitialSessionMode::Agent,
            sandbox: false,
            profile_name: None,
        };
        let registry_s = build_registry(&config_standalone).expect("registry standalone");
        registry_s.start_all().await.expect("start_all");

        let retained = Arc::new(std::sync::Mutex::new(None));
        let retained_clone = Arc::clone(&retained);
        let run_res = run_standalone_tui_session(&config_standalone, &registry_s, |port| async move {
            let session = port.hydrate_session().await?;
            port.send_turn(&session.active_thread_id, "hello").await?;
            *retained_clone.lock().unwrap() = Some(port);
            Err(std::io::Error::other("simulated tui exit").into())
        })
        .await;
        assert!(run_res.is_err());
        assert!(
            marker_standalone.exists(),
            "standalone exit must await engine.shutdown() even when Arc<EngineClientPort> is retained or runner errors"
        );
        drop(retained);
        registry_s.shutdown_all().await.expect("shutdown_all");

        let sock_path = temp.path().join("daemon_shutdown.sock");
        let config_daemon = BootstrapConfig {
            cwd: temp.path().to_path_buf(),
            search_path: None,
            acp_config_path: None,
            agent_bin_env: Some(script_daemon.to_string_lossy().into_owned()),
            agent_args_env: None,
            agent_auth_env: None,
            prefs_db_path: None,
            state_dir: temp.path().join("state_d"),
            default_db_path: temp.path().join("daemon.db"),
            default_socket_path: sock_path.clone(),
            initial_mode: InitialSessionMode::Agent,
            sandbox: false,
            profile_name: None,
        };
        let registry_d = Arc::new(build_registry(&config_daemon).expect("registry daemon"));
        registry_d.start_all().await.expect("start_all");

        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
        let sock_for_task = sock_path.clone();
        let cfg_for_task = config_daemon.clone();
        let reg_for_task = Arc::clone(&registry_d);
        let daemon_handle = tokio::spawn(async move {
            run_daemon_session(Some(sock_for_task), &cfg_for_task, &reg_for_task, async move {
                let _ = shutdown_rx.await;
            })
            .await
        });

        for _ in 0..50 {
            if sock_path.exists() && tokio::net::UnixStream::connect(&sock_path).await.is_ok() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let client = UnixSocketEngineClient::connect(&sock_path)
            .await
            .expect("connect");
        let main = client.ensure_main_thread().await.expect("ensure main");
        client
            .send_turn_for_thread(&main.thread_id, "hello daemon")
            .await
            .expect("send turn");

        let _ = shutdown_tx.send(());
        daemon_handle
            .await
            .expect("join")
            .expect("daemon exit");
        assert!(
            marker_daemon.exists(),
            "daemon exit must await engine.shutdown() before returning"
        );
        registry_d.shutdown_all().await.expect("shutdown_all");
    }
}
