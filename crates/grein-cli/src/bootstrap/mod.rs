pub mod adapter;
mod cli_dispatch;
pub mod exec_reload;
pub mod launch_menu;
pub mod plugins;
pub mod policy;
pub mod profile_runtime;
pub mod quota;
pub mod registry;
mod session_runner;
pub mod worktree_root;

pub use session_runner::{
    run_remote_session_with_transport, run_remote_session_with_transport_and_runner,
};

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use grein_acp::{PermissionPolicyPort, PolicyGate, StdioAgentDriverFactory};
use grein_core::port::outbound::{PreferenceRepository, SessionRepository};
use grein_core::prefs::{
    default_prefs_db_path, JsonSettingsCodec, TomlSettingsCodec, UserPrefsStore,
};
use grein_core::profiles::IsolationBackend;
use grein_core::storage::sqlite::SqliteStorage;
use grein_workspace::driver::{
    GitCliInspector, PtyShellExecutor, ShadowCopyIsolator, UnixPtySpawner, WorktreesBaseResolver,
};
use grein_workspace::{
    RoutingWorkspaceIsolator, WorkspaceIsolationPort, WorkspaceSnapshotPort, WorktreePatchPort,
};

use crate::args::Cli;
use crate::daemon::{default_db_path, default_socket_path, default_state_dir};
use crate::discovery::{discover_acp_agents, resolve_agents_configuration, AcpAgent, AcpAgentKind};
use crate::doctor::DoctorDeps;
use crate::engine::{
    AcpBackendConfig, AgentIsolationPort, EngineDependencies, EngineError, GreinEngine,
    InProcessEngine, IsolationBackendKey, RegisteredAgentProvider, ThreadUseCasePort,
    WorkspaceRoutingFactory,
};
use crate::headless::HeadlessDeps;
use crate::remote::ssh_provider::SshSocketForwardProvider;
use crate::remote::RemoteTarget;
use crate::sandbox_prefs::{SandboxPreferenceRepository, SandboxTempDir};
use crate::settings_cmd::SettingsDeps;
use crate::subagent_watch::{NoopSubagentObserver, SubagentObserverPort};

use adapter::{EngineClientPort, InitialSessionMode, LazyPrefsRepository};
use cli_dispatch::dispatch_cli;
use exec_reload::{exec_reload_process, ExitDisposition};
use plugins::{
    AgyAgentPlugin, ClaudeAgentPlugin, CustomAcpAgentPlugin, GitWorktreePlugin, ShadowCopyPlugin,
};
use registry::{FrozenPluginRegistry, PluginRegistryBuilder, RegistryError};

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
    pub worktrees_base_dir: Option<PathBuf>,
    pub shadow_base_dir: Option<PathBuf>,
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
            worktrees_base_dir: None,
            shadow_base_dir: None,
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

fn worktree_resolver_for_config(
    config: &BootstrapConfig,
    prefs: Option<Arc<dyn PreferenceRepository>>,
) -> Option<WorktreesBaseResolver> {
    if config.sandbox || config.worktrees_base_dir.is_some() {
        return None;
    }
    Some(worktree_root::build_worktrees_base_resolver(prefs))
}

pub fn build_registry(config: &BootstrapConfig) -> Result<FrozenPluginRegistry, RegistryError> {
    let prefs: Option<Arc<dyn PreferenceRepository>> =
        (!config.sandbox && config.worktrees_base_dir.is_none()).then(|| {
            Arc::new(LazyPrefsRepository::for_path(config.prefs_db_path.clone()))
                as Arc<dyn PreferenceRepository>
        });
    build_registry_with_optional_prefs(config, prefs)
}

pub fn build_registry_with_prefs(
    config: &BootstrapConfig,
    prefs: Arc<dyn PreferenceRepository>,
) -> Result<FrozenPluginRegistry, RegistryError> {
    build_registry_with_optional_prefs(config, Some(prefs))
}

fn build_registry_with_optional_prefs(
    config: &BootstrapConfig,
    prefs: Option<Arc<dyn PreferenceRepository>>,
) -> Result<FrozenPluginRegistry, RegistryError> {
    let mut builder = PluginRegistryBuilder::new();
    let resolver = worktree_resolver_for_config(config, prefs);
    builder.register_workspace_plugin(Arc::new(GitWorktreePlugin::with_bases_and_resolver(
        config.worktrees_base_dir.clone(),
        config.shadow_base_dir.clone(),
        resolver.clone(),
    )))?;
    builder.register_workspace_plugin(Arc::new(ShadowCopyPlugin::with_bases_and_resolver(
        config.worktrees_base_dir.clone(),
        config.shadow_base_dir.clone(),
        resolver,
    )))?;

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
        match resolve_agents_configuration(
            config.acp_config_path.as_deref(),
            config.search_path.as_deref(),
        ) {
            Ok(agents) => agents,
            Err(err) => {
                tracing::warn!(
                    path = ?config.acp_config_path,
                    error = ?err,
                    "failed to parse agent configuration; falling back to auto-discovery"
                );
                discover_acp_agents(config.search_path.as_deref())
            }
        }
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
        builder
            .register_agent_plugin(Arc::new(CustomAcpAgentPlugin::from_discovered(idx, agent)))?;
    }

    Ok(builder.freeze())
}

pub fn build_prefs_repository(
    config: &BootstrapConfig,
) -> grein_core::error::Result<Arc<dyn PreferenceRepository>> {
    if config.sandbox {
        let repo = SandboxPreferenceRepository::from_path(config.prefs_db_path.as_deref())?;
        return Ok(Arc::new(repo));
    }
    Ok(Arc::new(LazyPrefsRepository::for_path(
        config.prefs_db_path.clone(),
    )))
}

fn build_routing_isolator_with_resolver(
    worktrees_base_dir: Option<&PathBuf>,
    shadow_base_dir: Option<&PathBuf>,
    snapshots_base_dir: Option<&PathBuf>,
    worktrees_resolver: Option<WorktreesBaseResolver>,
) -> (Arc<RoutingWorkspaceIsolator>, PathBuf) {
    let git_patch = Arc::new(worktree_root::build_git_worktree_driver(
        worktrees_base_dir.map(PathBuf::as_path),
        worktrees_resolver,
    ));
    let shadow_patch = match shadow_base_dir {
        Some(base) => Arc::new(ShadowCopyIsolator::with_shadow_base(base.clone())),
        None => Arc::new(ShadowCopyIsolator::new()),
    };
    let snapshots_base = snapshots_base_dir
        .cloned()
        .or_else(|| shadow_base_dir.map(|sb| sb.with_file_name("snapshots")))
        .unwrap_or_else(grein_core::paths::snapshots_base_dir);
    let isolator = Arc::new(
        RoutingWorkspaceIsolator::with_drivers(git_patch, shadow_patch)
            .with_snapshots_base_dir(snapshots_base.clone()),
    );
    (isolator, snapshots_base)
}

fn build_routing_patch_and_snapshot_with_snapshots_base(
    worktrees_base_dir: Option<&PathBuf>,
    shadow_base_dir: Option<&PathBuf>,
    snapshots_base_dir: Option<&PathBuf>,
    worktrees_resolver: Option<WorktreesBaseResolver>,
) -> (
    Arc<dyn WorktreePatchPort>,
    Arc<dyn WorkspaceSnapshotPort>,
    PathBuf,
) {
    let (isolator, snapshots_base) = build_routing_isolator_with_resolver(
        worktrees_base_dir,
        shadow_base_dir,
        snapshots_base_dir,
        worktrees_resolver,
    );
    (isolator.clone(), isolator, snapshots_base)
}

fn workspace_routing_factory_with_prefs(
    prefs: Option<Arc<dyn PreferenceRepository>>,
) -> WorkspaceRoutingFactory {
    Arc::new(
        move |worktrees_base_dir, shadow_base_dir, snapshots_base_dir| {
            let resolver = worktrees_base_dir
                .is_none()
                .then(|| worktree_root::build_worktrees_base_resolver(prefs.clone()));
            let (patch, snapshot, _) = build_routing_patch_and_snapshot_with_snapshots_base(
                worktrees_base_dir.as_ref(),
                shadow_base_dir.as_ref(),
                snapshots_base_dir.as_ref(),
                resolver,
            );
            (patch, snapshot)
        },
    )
}

pub fn workspace_routing_factory() -> WorkspaceRoutingFactory {
    let lazy_prefs: Arc<dyn PreferenceRepository> = Arc::new(LazyPrefsRepository::from_env());
    workspace_routing_factory_with_prefs(Some(lazy_prefs))
}

pub fn engine_deps_for_storage(
    storage: Arc<dyn SessionRepository>,
    cwd: PathBuf,
    acp_config: Option<AcpBackendConfig>,
) -> EngineDependencies {
    let mut deps = EngineDependencies::for_storage(storage, cwd, acp_config);
    deps.workspace_routing_factory = Some(workspace_routing_factory());
    deps
}

pub fn open_engine(db_path: &Path) -> Result<InProcessEngine, EngineError> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let acp_config = AcpBackendConfig::discover_default(cwd.clone());
    open_engine_with_config(db_path, cwd, acp_config)
}

pub fn open_engine_with_config(
    db_path: &Path,
    cwd: PathBuf,
    acp_config: Option<AcpBackendConfig>,
) -> Result<InProcessEngine, EngineError> {
    if let Some(parent) = db_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| EngineError::Storage(e.to_string()))?;
        }
    }
    let storage = SqliteStorage::open(db_path).map_err(|e| EngineError::Storage(e.to_string()))?;
    let engine = engine_from_storage_with_config(storage, cwd, acp_config)?;
    if let Some(parent) = db_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        engine.set_state_dir(parent.to_path_buf());
    }
    Ok(engine)
}

pub fn in_memory_engine() -> Result<InProcessEngine, EngineError> {
    let storage = SqliteStorage::in_memory().map_err(|e| EngineError::Storage(e.to_string()))?;
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    engine_from_storage_with_config(storage, cwd, None)
}

pub fn engine_from_storage(storage: SqliteStorage) -> Result<InProcessEngine, EngineError> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    engine_from_storage_with_config(storage, cwd, None)
}

pub fn engine_from_storage_with_config(
    storage: SqliteStorage,
    cwd: PathBuf,
    acp_config: Option<AcpBackendConfig>,
) -> Result<InProcessEngine, EngineError> {
    InProcessEngine::with_dependencies(engine_deps_for_storage(Arc::new(storage), cwd, acp_config))
}

pub fn build_engine_dependencies(
    storage: Arc<dyn SessionRepository>,
    config: &BootstrapConfig,
    registry: &FrozenPluginRegistry,
) -> Result<EngineDependencies, EngineError> {
    let prefs = build_prefs_repository(config).map_err(|e| EngineError::Storage(e.to_string()))?;
    Ok(build_engine_dependencies_with_prefs(
        storage, config, registry, prefs,
    ))
}

fn select_workspace_isolator(
    ws_plugin: Option<&Arc<dyn registry::WorkspacePlugin>>,
    config: &BootstrapConfig,
    worktree_resolver: Option<&WorktreesBaseResolver>,
    routing_isolator: &Arc<RoutingWorkspaceIsolator>,
) -> Arc<dyn WorkspaceIsolationPort> {
    match ws_plugin {
        Some(plugin)
            if worktree_resolver.is_some()
                && matches!(
                    plugin.id(),
                    "workspace.git_worktree" | "workspace.shadow_copy"
                ) =>
        {
            Arc::clone(routing_isolator) as Arc<dyn WorkspaceIsolationPort>
        }
        Some(plugin) => plugin.workspace_isolator(),
        None if worktree_resolver.is_some() => {
            Arc::clone(routing_isolator) as Arc<dyn WorkspaceIsolationPort>
        }
        None => Arc::new(worktree_root::build_git_worktree_driver(
            config.worktrees_base_dir.as_deref(),
            None,
        )),
    }
}

pub fn build_engine_dependencies_with_prefs(
    storage: Arc<dyn SessionRepository>,
    config: &BootstrapConfig,
    registry: &FrozenPluginRegistry,
    prefs: Arc<dyn PreferenceRepository>,
) -> EngineDependencies {
    let ws_plugin = registry.select_workspace_plugin(&config.cwd);
    let worktree_resolver = worktree_resolver_for_config(config, Some(Arc::clone(&prefs)));
    let (routing_isolator, snapshots_base_dir) = build_routing_isolator_with_resolver(
        config.worktrees_base_dir.as_ref(),
        config.shadow_base_dir.as_ref(),
        None,
        worktree_resolver.clone(),
    );
    let workspace = select_workspace_isolator(
        ws_plugin,
        config,
        worktree_resolver.as_ref(),
        &routing_isolator,
    );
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
                quota_provider: agent.quota_provider(),
            }
        })
        .collect();

    let policy_mode = prefs
        .tool_approval_policy()
        .unwrap_or_else(|_| "safe".to_string());
    let runtime_policy = policy::build_runtime_policy(&policy_mode, &config.cwd);
    let policy_gate: Arc<dyn PermissionPolicyPort> = Arc::new(PolicyGate::new(runtime_policy));
    let container_runtime: Arc<dyn grein_workspace::ContainerRuntimePort> =
        Arc::new(grein_workspace::PodmanCliRuntime::new());
    let mut isolation_backends: HashMap<IsolationBackendKey, Arc<dyn AgentIsolationPort>> =
        HashMap::new();
    isolation_backends.insert(
        IsolationBackend::Host.into(),
        Arc::new(
            profile_runtime::HostIsolatedConfigProvider::with_container_runtime(Arc::clone(
                &container_runtime,
            )),
        ),
    );
    isolation_backends.insert(
        IsolationBackend::Podman.into(),
        Arc::new(profile_runtime::PodmanPodIsolationProvider::new(
            container_runtime,
        )),
    );

    let worktree_patch: Arc<dyn WorktreePatchPort> =
        Arc::clone(&routing_isolator) as Arc<dyn WorktreePatchPort>;
    let worktree_snapshot: Arc<dyn WorkspaceSnapshotPort> = routing_isolator;
    let routing_factory =
        workspace_routing_factory_with_prefs((!config.sandbox).then(|| Arc::clone(&prefs)));

    EngineDependencies {
        storage,
        agent_factory,
        policy: Some(policy_gate),
        pty_spawner: Arc::new(UnixPtySpawner::new()),
        workspace,
        worktree_patch: Some(worktree_patch),
        worktree_snapshot: Some(worktree_snapshot),
        workspace_routing_factory: Some(routing_factory),
        git_inspector,
        shell: Arc::new(PtyShellExecutor::new()),
        subagent_observer,
        cwd: config.cwd.clone(),
        acp_config,
        providers,
        prefs: Some(prefs),
        isolation_backends,
        policy_resolver: Arc::new(policy::BootstrapPolicyResolver),
        profile_name: config.profile_name.clone(),
        worktrees_base_dir: config.worktrees_base_dir.clone(),
        shadow_base_dir: config.shadow_base_dir.clone(),
        snapshots_base_dir: Some(snapshots_base_dir),
        session_rpc_timeout: None,
        grein_bin_override: None,
        command_discovery: Some(Arc::new(
            crate::skills_discovery::FsAgentCommandDiscoveryProvider::new(),
        )),
    }
}

pub fn build_engine_for_db(
    db_path: &Path,
    config: &BootstrapConfig,
    registry: &FrozenPluginRegistry,
) -> Result<InProcessEngine, EngineError> {
    let prefs = build_prefs_repository(config).map_err(|e| EngineError::Storage(e.to_string()))?;
    build_engine_for_db_with_prefs(db_path, config, registry, prefs)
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
    let storage = SqliteStorage::open(db_path).map_err(|e| EngineError::Storage(e.to_string()))?;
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
    let storage = SqliteStorage::in_memory().map_err(|e| EngineError::Storage(e.to_string()))?;
    let deps = build_engine_dependencies(Arc::new(storage), config, registry)?;
    let engine = InProcessEngine::with_dependencies(deps)?;
    engine.set_state_dir(config.state_dir.clone());
    Ok(Arc::new(engine))
}

pub fn build_doctor_deps(config: &BootstrapConfig, registry: &FrozenPluginRegistry) -> DoctorDeps {
    let discovered = registry.discovered_agents();
    let cfg_path = config.acp_config_path.clone();
    let search_path = config.search_path.clone();
    let sandbox = config.sandbox;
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
        prefs_db_probe: Arc::new(move |path| {
            if sandbox {
                UserPrefsStore::open_read_only_snapshot(path)
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            } else {
                UserPrefsStore::open(path)
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            }
        }),
        agent_discoverer: Arc::new(move || match cfg_path.as_deref() {
            Some(path) => resolve_agents_configuration(Some(path), search_path.as_deref()),
            None => Ok(discovered.clone()),
        }),
        container_runtime: Arc::new(grein_workspace::PodmanCliRuntime::new()),
    }
}

pub fn build_headless_deps(
    config: &BootstrapConfig,
    _registry: &FrozenPluginRegistry,
) -> HeadlessDeps {
    let search_path = config.search_path.clone();

    HeadlessDeps {
        cwd: config.cwd.clone(),
        state_dir: config.state_dir.clone(),
        default_db_path: config.default_db_path.clone(),
        default_socket_path: config.default_socket_path.clone(),
        list_threads_read_only: Arc::new(crate::headless::read_threads_read_only),
        resolve_agents: Arc::new(move |cfg| {
            resolve_agents_configuration(cfg, search_path.as_deref())
        }),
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
        let write_repo = if read_only {
            None
        } else {
            Some(Arc::clone(&repo))
        };
        return Ok(SettingsDeps {
            read_repo: repo,
            write_repo,
            toml_codec: Arc::new(TomlSettingsCodec),
            json_codec: Arc::new(JsonSettingsCodec),
        });
    }
    if config.sandbox {
        let repo: Arc<dyn PreferenceRepository> = Arc::new(SandboxPreferenceRepository::from_path(
            config.prefs_db_path.as_deref(),
        )?);
        let write_repo = if read_only {
            None
        } else {
            Some(Arc::clone(&repo))
        };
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
    let prefs = build_prefs_repository(config)?;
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
        match ThreadUseCasePort::focus_or_create_workspace_for_mode_and_profile(
            &*engine,
            &config.cwd,
            target_kind,
            config.profile_name.as_deref(),
        )
        .await
        {
            Ok(tid) => Some(tid.0.to_string()),
            Err(err) if config.profile_name.is_some() => {
                engine.shutdown().await;
                return Err(Box::new(err));
            }
            Err(_) => None,
        }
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

pub fn validate_remote_cli_args(cli: &Cli) -> Result<Option<RemoteTarget>, String> {
    let Some(host) = cli.remote.as_deref() else {
        return Ok(None);
    };
    if cli.sandbox {
        return Err("--remote cannot be combined with --sandbox".to_string());
    }
    if cli.menu {
        return Err(
            "--remote attaches directly to an existing remote daemon and cannot be combined with --menu"
                .to_string(),
        );
    }
    if cli.profile.is_some() {
        return Err(
            "--remote attaches to an existing remote daemon and cannot be combined with --profile"
                .to_string(),
        );
    }
    if cli.command.is_some() {
        return Err(
            "--remote currently supports interactive TUI attach only (omit subcommands)"
                .to_string(),
        );
    }
    RemoteTarget::parse(host, cli.remote_socket.clone())
        .map(Some)
        .map_err(|e| e.to_string())
}

pub async fn run_cli(cli: Cli) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if let Some(target) = validate_remote_cli_args(&cli)
        .map_err(|msg| std::io::Error::new(std::io::ErrorKind::InvalidInput, msg))?
    {
        if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "--remote requires an interactive terminal (stdin and stdout must be TTYs)",
            )
            .into());
        }
        let config = BootstrapConfig::from_env(InitialSessionMode::Terminal);
        let prefs = build_prefs_repository(&config)?;
        let provider = SshSocketForwardProvider::new();
        return session_runner::run_remote_session_with_transport(
            &target, &provider, &config, prefs,
        )
        .await;
    }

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
        config.worktrees_base_dir = Some(sb.path().join("worktrees"));
        config.shadow_base_dir = Some(sb.path().join("shadow"));
        Arc::new(SandboxPreferenceRepository::from_path(
            config.prefs_db_path.as_deref(),
        )?)
    } else {
        build_prefs_repository(&config)?
    };

    let registry = build_registry_with_prefs(&config, Arc::clone(&prefs))?;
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
                config.sandbox,
                config.profile_name.as_deref(),
            );
            drop(_sandbox_guard);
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
                config.sandbox,
                config.profile_name.as_deref(),
            );
            drop(_sandbox_guard);
            let err = exec_reload_process(argv0.as_deref(), &tail);
            Err(Box::new(err))
        }
    }
}
#[cfg(test)]
mod quota_schema_test;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_plugins;
#[cfg(test)]
mod tests_profile_runtime;
