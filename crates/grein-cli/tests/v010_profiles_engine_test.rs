use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use grein_acp::{
    AcpInitializeResult, AcpMcpCapabilities, AcpMcpServer, AcpPermissionOption, AcpSessionInfo,
    AcpSpawnConfig, AcpUsage, AgentDriver, AgentDriverError, AgentDriverFactory, DriverEvent,
    PermissionPolicyPort, PolicyGate,
};
use grein_cli::bootstrap::adapter::{EngineClientPort, InitialSessionMode};
use grein_cli::bootstrap::engine_deps_for_storage;
use grein_cli::bootstrap::policy::build_runtime_policy;
use grein_cli::bootstrap::profile_runtime::{
    AgentIsolationPort, HostIsolatedConfigProvider, PodmanPodIsolationProvider,
};
use grein_cli::engine::{
    dispatch_json_rpc, AcpBackendConfig, AgentTurnPort, EngineClient, InProcessEngine,
    ProfileUseCasePort, TerminalPtyUseCasePort, ThreadUseCasePort,
};
use grein_core::model::{AuthorRole, ConversationNode, ThreadKind};
use grein_core::port::outbound::{PreferenceRepository, SessionRepository};
use grein_core::profiles::{
    BadgeTone, IsolationBackend, IsolationConfig, McpServerConfig, McpTransport, MountSpec,
    PodmanProfileConfig, ProfileConfig, ProfilePolicyConfig, WorkspaceMountMode,
    DEFAULT_PROFILE_NAME,
};
use grein_core::storage::sqlite::SqliteStorage;
use grein_core::UserPrefsStore;
use grein_tui::engine_port::TuiEnginePort;
use grein_workspace::{
    ContainerError, ContainerExecSpec, ContainerRunSpec, ContainerRuntimePort,
    ContainerRuntimeStatus, PodInfo, PodSpec,
};
use serde_json::{json, Value};
use tokio::sync::mpsc;

fn init_git_repo(dir: &Path) -> PathBuf {
    std::fs::create_dir_all(dir).expect("mkdir repo");
    let run = |args: &[&str]| {
        let status = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .status()
            .expect("run git");
        assert!(status.success(), "git {args:?} failed");
    };
    run(&["init"]);
    run(&["config", "user.email", "test@grein.local"]);
    run(&["config", "user.name", "Grein Test"]);
    std::fs::write(dir.join("README.md"), "seed\n").expect("write readme");
    run(&["add", "."]);
    run(&["commit", "-m", "initial"]);
    std::fs::canonicalize(dir).expect("canonicalize repo")
}

#[derive(Debug, Clone)]
struct RecordedNewSession {
    cwd: PathBuf,
    mcp_servers: Vec<AcpMcpServer>,
}

#[derive(Debug, Default)]
struct RecordedDriverState {
    spawns: Vec<AcpSpawnConfig>,
    new_sessions: Vec<RecordedNewSession>,
    prompt_calls: Vec<(String, String)>,
    permission_responses: Vec<(String, bool)>,
    closed_sessions: Vec<String>,
}

struct MockAcpDriver {
    running: AtomicBool,
    seq: AtomicU32,
    state: Arc<Mutex<RecordedDriverState>>,
    subscribers: Mutex<HashMap<String, mpsc::UnboundedSender<DriverEvent>>>,
    permission_tool_title: Mutex<Option<String>>,
}

impl MockAcpDriver {
    fn new(state: Arc<Mutex<RecordedDriverState>>) -> Self {
        Self {
            running: AtomicBool::new(true),
            seq: AtomicU32::new(1),
            state,
            subscribers: Mutex::new(HashMap::new()),
            permission_tool_title: Mutex::new(None),
        }
    }

    fn set_permission_tool(&self, title: Option<&str>) {
        *self.permission_tool_title.lock().unwrap() = title.map(ToOwned::to_owned);
    }
}

#[async_trait]
impl AgentDriver for MockAcpDriver {
    fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    async fn initialize(&self) -> Result<AcpInitializeResult, AgentDriverError> {
        Ok(AcpInitializeResult {
            protocol_version: 1,
            agent_name: Some("mock-acp".into()),
            agent_version: Some("1.0".into()),
            supports_system_prompt_append: true,
            supports_image_prompts: false,
            load_session: false,
            session_capabilities: Default::default(),
            mcp_capabilities: Some(AcpMcpCapabilities {
                http: true,
                sse: true,
            }),
            auth_method_ids: Vec::new(),
        })
    }

    async fn authenticate(&self, _method_id: &str) -> Result<(), AgentDriverError> {
        Ok(())
    }

    async fn new_session(
        &self,
        cwd: &Path,
        system_prompt_append: Option<&str>,
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        self.new_session_with_mcp(cwd, system_prompt_append, &[])
            .await
    }

    async fn new_session_with_mcp(
        &self,
        cwd: &Path,
        _system_prompt_append: Option<&str>,
        mcp_servers: &[AcpMcpServer],
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        let id = format!("mock-sess-{}", self.seq.fetch_add(1, Ordering::Relaxed));
        self.state
            .lock()
            .unwrap()
            .new_sessions
            .push(RecordedNewSession {
                cwd: cwd.to_path_buf(),
                mcp_servers: mcp_servers.to_vec(),
            });
        Ok(AcpSessionInfo {
            session_id: id,
            current_model_id: Some("mock-model".into()),
            current_mode_id: Some("default".into()),
            available_models: Vec::new(),
            available_modes: Vec::new(),
            config_options: Vec::new(),
            available_commands: Vec::new(),
        })
    }

    async fn submit_prompt(&self, session_id: &str, prompt: &str) -> Result<(), AgentDriverError> {
        self.state
            .lock()
            .unwrap()
            .prompt_calls
            .push((session_id.to_string(), prompt.to_string()));
        let perm_title = self.permission_tool_title.lock().unwrap().clone();
        if let Some(tx) = self.subscribers.lock().unwrap().get(session_id).cloned() {
            let sid = session_id.to_string();
            let reply = format!("reply:{prompt}");
            tokio::spawn(async move {
                if let Some(title) = perm_title {
                    let _ = tx.send(DriverEvent::PermissionRequested {
                        request_id: json!("perm-1"),
                        session_id: sid.clone(),
                        tool_call_id: "tc-1".to_string(),
                        tool_name: title.clone(),
                        title,
                        args: json!({}),
                        kind: None,
                        claude_tool_name: None,
                        options: vec![
                            AcpPermissionOption {
                                option_id: "allow-once".into(),
                                name: "Allow once".into(),
                                kind: "allow_once".into(),
                            },
                            AcpPermissionOption {
                                option_id: "reject-once".into(),
                                name: "Reject once".into(),
                                kind: "reject_once".into(),
                            },
                        ],
                    });
                    tokio::time::sleep(Duration::from_millis(40)).await;
                }
                let _ = tx.send(DriverEvent::StreamChunk {
                    session_id: sid.clone(),
                    text: reply,
                    parent_tool_use_id: None,
                });
                let _ = tx.send(DriverEvent::PromptCompleted {
                    session_id: sid,
                    stop_reason: "end_turn".into(),
                    usage: Some(AcpUsage::default()),
                });
            });
        }
        Ok(())
    }

    async fn send_prompt(
        &self,
        session_id: &str,
        prompt: &str,
    ) -> Result<mpsc::UnboundedReceiver<DriverEvent>, AgentDriverError> {
        let rx = self.subscribe_session(session_id);
        self.submit_prompt(session_id, prompt).await?;
        Ok(rx)
    }

    async fn cancel_session(&self, _session_id: &str) -> Result<(), AgentDriverError> {
        Ok(())
    }

    async fn close_session(&self, session_id: &str) -> Result<(), AgentDriverError> {
        self.state
            .lock()
            .unwrap()
            .closed_sessions
            .push(session_id.to_string());
        Ok(())
    }

    async fn respond_permission(
        &self,
        request_id: Value,
        option_id: Option<&str>,
    ) -> Result<(), AgentDriverError> {
        let id_str = request_id.as_str().unwrap_or_default().to_string();
        let approved = option_id == Some("allow-once");
        self.state
            .lock()
            .unwrap()
            .permission_responses
            .push((id_str, approved));
        Ok(())
    }

    fn subscribe_session(&self, session_id: &str) -> mpsc::UnboundedReceiver<DriverEvent> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.subscribers
            .lock()
            .unwrap()
            .insert(session_id.to_string(), tx);
        rx
    }

    async fn shutdown(&self) -> Result<(), AgentDriverError> {
        self.running.store(false, Ordering::SeqCst);
        Ok(())
    }
}

struct RecordingDriverFactory {
    state: Arc<Mutex<RecordedDriverState>>,
    drivers: Mutex<Vec<Arc<MockAcpDriver>>>,
    permission_tool_title: Mutex<Option<String>>,
}

impl RecordingDriverFactory {
    fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(RecordedDriverState::default())),
            drivers: Mutex::new(Vec::new()),
            permission_tool_title: Mutex::new(None),
        }
    }

    fn set_permission_tool(&self, title: Option<&str>) {
        let owned = title.map(ToOwned::to_owned);
        *self.permission_tool_title.lock().unwrap() = owned.clone();
        for drv in self.drivers.lock().unwrap().iter() {
            drv.set_permission_tool(owned.as_deref());
        }
    }
}

#[async_trait]
impl AgentDriverFactory for RecordingDriverFactory {
    async fn spawn(
        &self,
        config: &AcpSpawnConfig,
    ) -> Result<Arc<dyn AgentDriver>, AgentDriverError> {
        self.state.lock().unwrap().spawns.push(config.clone());
        let drv = Arc::new(MockAcpDriver::new(Arc::clone(&self.state)));
        let perm = self.permission_tool_title.lock().unwrap().clone();
        drv.set_permission_tool(perm.as_deref());
        self.drivers.lock().unwrap().push(Arc::clone(&drv));
        Ok(drv)
    }
}

#[derive(Default)]
struct MockContainerRuntime {
    ensured_pods: Mutex<Vec<PodSpec>>,
    started_sidecars: Mutex<Vec<ContainerRunSpec>>,
    stdio_specs: Mutex<Vec<ContainerRunSpec>>,
    removed_pods: Mutex<Vec<(String, bool)>>,
}

impl ContainerRuntimePort for MockContainerRuntime {
    fn runtime_name(&self) -> &str {
        "podman-mock"
    }

    fn check_availability(&self) -> ContainerRuntimeStatus {
        ContainerRuntimeStatus {
            available: true,
            runtime_name: "podman-mock".into(),
            version: Some("5.0.0-mock".into()),
            detail: "ok".into(),
        }
    }

    fn ensure_pod(&self, spec: &PodSpec) -> Result<String, ContainerError> {
        self.ensured_pods.lock().unwrap().push(spec.clone());
        Ok(spec.name.clone())
    }

    fn start_sidecar(&self, spec: &ContainerRunSpec) -> Result<String, ContainerError> {
        self.started_sidecars.lock().unwrap().push(spec.clone());
        Ok(spec
            .container_name
            .clone()
            .unwrap_or_else(|| "sidecar-1".into()))
    }

    fn build_stdio_command(
        &self,
        spec: &ContainerRunSpec,
    ) -> Result<(String, Vec<String>), ContainerError> {
        self.stdio_specs.lock().unwrap().push(spec.clone());
        let mut args = vec!["run".into(), "--rm".into(), "-i".into()];
        if let Some(pod) = spec.pod_name.as_deref() {
            args.push("--pod".into());
            args.push(pod.to_string());
        }
        if spec.cap_drop_all {
            args.push("--cap-drop=ALL".into());
        }
        for m in &spec.mounts {
            let mode = if m.read_only { "ro" } else { "rw" };
            args.push("-v".into());
            args.push(format!("{}:{}:{}", m.source.display(), m.target, mode));
        }
        args.push(spec.image.clone());
        args.extend(spec.command.iter().cloned());
        Ok(("podman".into(), args))
    }

    fn build_exec_command(
        &self,
        spec: &ContainerExecSpec,
    ) -> Result<(String, Vec<String>), ContainerError> {
        let mut args = vec!["exec".into(), "-i".into(), spec.container_name.clone()];
        args.extend(spec.command.iter().cloned());
        Ok(("podman".into(), args))
    }

    fn remove_pod(&self, pod_name: &str, force: bool) -> Result<(), ContainerError> {
        self.removed_pods
            .lock()
            .unwrap()
            .push((pod_name.to_string(), force));
        Ok(())
    }

    fn list_managed_pods(&self) -> Result<Vec<PodInfo>, ContainerError> {
        Ok(Vec::new())
    }
}

fn make_profile(name: &str) -> ProfileConfig {
    let mut cfg = ProfileConfig::builtin_default();
    cfg.name = name.to_string();
    cfg
}

#[tokio::test]
async fn test_option_b_profile_root_hierarchy_metadata_rpc_and_legacy_migration() {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo = init_git_repo(&temp.path().join("repo"));
    let prefs_db = temp.path().join("prefs.db");
    let session_db = temp.path().join("session.db");

    let prefs = Arc::new(UserPrefsStore::open(&prefs_db).expect("open prefs"));
    // Out-of-the-box cleanliness: only "default" exists initially.
    let initial_profiles = prefs.list_profiles().expect("list initial profiles");
    assert_eq!(initial_profiles.len(), 1);
    assert_eq!(initial_profiles[0].name, DEFAULT_PROFILE_NAME);
    assert_eq!(
        prefs.default_profile().ok().as_deref(),
        Some(DEFAULT_PROFILE_NAME)
    );

    let mut prod_ro = make_profile("prod-ro");
    prod_ro.badge = Some("PROD-RO".into());
    prod_ro.badge_tone = BadgeTone::Warning;
    prod_ro.prompt_on_enter = true;
    prod_ro.description = Some("Read-only prod profile".into());
    prefs.upsert_profile(&prod_ro).expect("upsert prod-ro");

    // Seed legacy DB with 2 root threads lacking parent_thread_id / profile_id.
    let storage = Arc::new(SqliteStorage::open(&session_db).expect("open session db"));
    let r1 = ConversationNode::new_root(AuthorRole::System, "");
    let r2 = ConversationNode::new_root(AuthorRole::System, "");
    storage.insert_node(&r1).expect("insert r1");
    storage.insert_node(&r2).expect("insert r2");
    let legacy_1 = storage
        .create_thread_with_title(r1.id, grein_core::model::AnchorId::new(), "Main")
        .expect("legacy 1");
    let legacy_2 = storage
        .create_thread_with_title(r2.id, grein_core::model::AnchorId::new(), "Legacy Two")
        .expect("legacy 2");

    let mut deps = engine_deps_for_storage(
        Arc::clone(&storage) as Arc<dyn SessionRepository>,
        repo.clone(),
        None,
    );
    deps.prefs = Some(Arc::clone(&prefs) as Arc<dyn PreferenceRepository>);
    let engine = Arc::new(InProcessEngine::with_dependencies(deps).expect("engine"));

    // Legacy DB threads migrated under a depth-0 ProfileRoot Group.
    let migrated_meta = engine.thread_metadata().await.expect("migrated meta");
    assert_eq!(migrated_meta.len(), 3);
    let legacy_root_group = migrated_meta
        .iter()
        .find(|m| m.kind == ThreadKind::Group && m.parent_thread_id.is_none())
        .expect("migrated ProfileRoot group");
    assert_eq!(legacy_root_group.profile_id.as_deref(), Some("default"));
    assert_eq!(legacy_root_group.profile_badge, None);
    for legacy_tid in [legacy_1.0.to_string(), legacy_2.0.to_string()] {
        let m = migrated_meta
            .iter()
            .find(|m| m.thread_id == legacy_tid)
            .expect("legacy thread meta");
        assert_eq!(
            m.parent_thread_id.as_deref(),
            Some(legacy_root_group.thread_id.as_str())
        );
        assert_eq!(m.profile_id.as_deref(), Some("default"));
    }

    // EngineClientPort::create_root_with_profile + list_profiles + set_default_profile
    let port = EngineClientPort::new_with_mode_and_prefs(
        EngineClient::in_process(Arc::clone(&engine)),
        InitialSessionMode::Agent,
        Arc::clone(&prefs) as Arc<dyn PreferenceRepository>,
    );
    let listed = port.list_profiles().await.expect("list_profiles");
    assert_eq!(listed.len(), 2);
    assert!(listed.iter().any(|p| p.name == "default" && p.is_default));
    assert!(listed
        .iter()
        .any(|p| p.name == "prod-ro" && p.badge.as_deref() == Some("PROD-RO")));

    let prod_child = port
        .create_root_with_profile(
            Some("Prod Agent"),
            Some(&repo.to_string_lossy()),
            Some("prod-ro"),
        )
        .await
        .expect("create_root_with_profile");

    // Child fork & child terminal inherit prod-ro profile metadata from depth-0 ProfileRoot.
    let forked = engine
        .fork_thread_with_title(Some(&prod_child.id), Some("Prod Fork"))
        .await
        .expect("fork under prod-ro");
    let term = engine
        .create_terminal(Some(&prod_child.id), Some("Prod Shell"), None, 24, 80)
        .await
        .expect("terminal under prod-ro");

    let meta = engine.thread_metadata().await.expect("meta");
    let prod_child_meta = meta.iter().find(|m| m.thread_id == prod_child.id).unwrap();
    let prod_root_id = prod_child_meta
        .parent_thread_id
        .as_deref()
        .expect("prod child must sit under ProfileRoot");
    let prod_root_meta = meta.iter().find(|m| m.thread_id == prod_root_id).unwrap();
    assert_eq!(prod_root_meta.kind, ThreadKind::Group);
    assert_eq!(prod_root_meta.parent_thread_id, None);
    assert_eq!(prod_root_meta.profile_id.as_deref(), Some("prod-ro"));
    assert_eq!(prod_root_meta.profile_badge.as_deref(), Some("PROD-RO"));
    assert_eq!(
        prod_root_meta.profile_badge_tone.as_deref(),
        Some("warning")
    );
    assert!(prod_root_meta.profile_prompt_on_enter);

    for tid in [prod_child.id, forked.thread_id, term.thread_id] {
        let m = meta.iter().find(|m| m.thread_id == tid).unwrap();
        assert_eq!(m.profile_id.as_deref(), Some("prod-ro"));
        assert_eq!(m.profile_badge.as_deref(), Some("PROD-RO"));
        assert_eq!(m.profile_badge_tone.as_deref(), Some("warning"));
        assert!(m.profile_prompt_on_enter);
    }

    // RPC profiles.list / profiles.set_default / session.create_root_thread(profile_id)
    let rpc_list: Value = serde_json::from_str(
        &dispatch_json_rpc(
            engine.as_ref(),
            &json!({"jsonrpc": "2.0", "id": 1, "method": "profiles.list", "params": {}})
                .to_string(),
        )
        .await,
    )
    .unwrap();
    assert_eq!(rpc_list["result"].as_array().unwrap().len(), 2);

    let rpc_set: Value = serde_json::from_str(
        &dispatch_json_rpc(
            engine.as_ref(),
            &json!({"jsonrpc": "2.0", "id": 2, "method": "profiles.set_default", "params": {"name": "prod-ro"}}).to_string(),
        )
        .await,
    )
    .unwrap();
    assert!(rpc_set.get("error").is_none(), "rpc error: {rpc_set:?}");
    let loaded_prefs = port.load_preferences().await.expect("load_preferences");
    assert_eq!(loaded_prefs.default_profile.as_deref(), Some("prod-ro"));

    let rpc_root: Value = serde_json::from_str(
        &dispatch_json_rpc(
            engine.as_ref(),
            &json!({"jsonrpc": "2.0", "id": 3, "method": "session.create_root_thread", "params": {"title": "RPC Default Root", "profile_id": "default"}}).to_string(),
        )
        .await,
    )
    .unwrap();
    let rpc_root_tid = rpc_root["result"]["thread_id"].as_str().unwrap();
    let after_rpc_meta = engine.thread_metadata().await.expect("after_rpc_meta");
    let rpc_meta = after_rpc_meta
        .iter()
        .find(|m| m.thread_id == rpc_root_tid)
        .unwrap();
    assert_eq!(rpc_meta.profile_id.as_deref(), Some("default"));
    assert_eq!(rpc_meta.profile_badge, None);

    engine.shutdown().await;
}

#[tokio::test]
async fn test_multi_root_same_repo_coexistence_and_terminal_profile_root() {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo_x = init_git_repo(&temp.path().join("repo_x"));
    let prefs_db = temp.path().join("prefs.db");
    let session_db = temp.path().join("session.db");

    let prefs = Arc::new(UserPrefsStore::open(&prefs_db).expect("open prefs"));
    let mut prod_ro = make_profile("prod-ro");
    prod_ro.badge = Some("RO".into());
    let mut prod_rw = make_profile("prod-rw");
    prod_rw.badge = Some("RW".into());
    prod_rw.badge_tone = BadgeTone::Warning;
    prefs.upsert_profile(&prod_ro).unwrap();
    prefs.upsert_profile(&prod_rw).unwrap();

    let storage = Arc::new(SqliteStorage::open(&session_db).expect("open db"));
    let mut deps =
        engine_deps_for_storage(storage as Arc<dyn SessionRepository>, repo_x.clone(), None);
    deps.prefs = Some(prefs as Arc<dyn PreferenceRepository>);
    let engine = Arc::new(InProcessEngine::with_dependencies(deps).expect("engine"));

    let def_a = engine
        .focus_or_create_workspace_for_mode_and_profile(&repo_x, ThreadKind::Agent, Some("default"))
        .await
        .expect("focus default");
    let ro_a = engine
        .focus_or_create_workspace_for_mode_and_profile(&repo_x, ThreadKind::Agent, Some("prod-ro"))
        .await
        .expect("focus prod-ro");
    assert_ne!(def_a, ro_a);
    let ro_a_again = engine
        .focus_or_create_workspace_for_mode_and_profile(&repo_x, ThreadKind::Agent, Some("prod-ro"))
        .await
        .expect("refocus prod-ro");
    assert_eq!(ro_a, ro_a_again);

    let rw_1 = engine
        .create_root_with_profile(
            Some("RW One"),
            Some(&repo_x.to_string_lossy()),
            Some("prod-rw"),
        )
        .await
        .expect("rw 1");
    let rw_2 = engine
        .create_root_with_profile(
            Some("RW Two"),
            Some(&repo_x.to_string_lossy()),
            Some("prod-rw"),
        )
        .await
        .expect("rw 2");
    assert_ne!(rw_1.thread_id, rw_2.thread_id);

    // Terminal root creation in existing (repo_x, default) attaches to existing ProfileRoot,
    // while terminal root creation in a fresh repo_y creates a new ProfileRoot + child Terminal.
    let repo_y = init_git_repo(&temp.path().join("repo_y"));
    let root_term_x = engine
        .create_terminal(
            None,
            Some("Standalone Term X"),
            Some(&repo_x.to_string_lossy()),
            24,
            80,
        )
        .await
        .expect("root terminal x");
    let root_term_y = engine
        .create_terminal(
            None,
            Some("Standalone Term Y"),
            Some(&repo_y.to_string_lossy()),
            24,
            80,
        )
        .await
        .expect("root terminal y");

    let meta = engine.thread_metadata().await.expect("meta");
    let depth0_groups: Vec<_> = meta
        .iter()
        .filter(|m| m.kind == ThreadKind::Group && m.parent_thread_id.is_none())
        .collect();
    assert_eq!(
        depth0_groups.len(),
        5,
        "expected default(repo_x), prod-ro(repo_x), 2x prod-rw(repo_x), and default(repo_y) ProfileRoots: {depth0_groups:?}"
    );
    let def_a_parent = meta
        .iter()
        .find(|m| m.thread_id == def_a.0.to_string())
        .and_then(|m| m.parent_thread_id.as_deref())
        .unwrap();
    let term_x_meta = meta
        .iter()
        .find(|m| m.thread_id == root_term_x.thread_id)
        .unwrap();
    assert_eq!(term_x_meta.kind, ThreadKind::Terminal);
    assert_eq!(term_x_meta.parent_thread_id.as_deref(), Some(def_a_parent));
    let term_y_meta = meta
        .iter()
        .find(|m| m.thread_id == root_term_y.thread_id)
        .unwrap();
    assert_eq!(term_y_meta.kind, ThreadKind::Terminal);
    assert!(term_y_meta.parent_thread_id.is_some());
    assert_ne!(term_y_meta.parent_thread_id.as_deref(), Some(def_a_parent));

    engine.shutdown().await;
}

#[tokio::test]
async fn test_host_isolation_scoped_drivers_mcp_json_env_and_live_policy_gate() {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo = init_git_repo(&temp.path().join("repo"));
    let state_dir = temp.path().join("state");
    let prefs_db = temp.path().join("prefs.db");
    let session_db = temp.path().join("session.db");

    std::env::set_var("GREIN_V010_HOST_SECRET_TEST", "secret-token-42");

    let prefs = Arc::new(UserPrefsStore::open(&prefs_db).expect("open prefs"));
    let mut isolated = make_profile("isolated-host");
    isolated.isolation.isolate_host_config = true;
    isolated.env.insert("API_MODE".into(), "read_only".into());
    isolated
        .env_from_host
        .push("GREIN_V010_HOST_SECRET_TEST".into());
    isolated.env_remove.push("GREIN_TEST_STRIP_VAR".into());
    isolated.mcp_servers = vec![
        McpServerConfig {
            name: "pg_ro".into(),
            transport: McpTransport::Stdio,
            command: Some("/usr/bin/pg-mcp".into()),
            args: vec!["--readonly".into()],
            url: None,
            headers: BTreeMap::new(),
            env: BTreeMap::from([("PG_ROLE".into(), "reader".into())]),
            env_from_host: vec!["GREIN_V010_HOST_SECRET_TEST".into()],
            image: None,
            network: None,
            mounts: Vec::new(),
            read_only_root: false,
        },
        McpServerConfig {
            name: "otel".into(),
            transport: McpTransport::Http,
            command: None,
            args: Vec::new(),
            url: Some("https://otel.internal/mcp".into()),
            headers: BTreeMap::from([("Authorization".into(), "Bearer x".into())]),
            env: BTreeMap::new(),
            env_from_host: Vec::new(),
            image: None,
            network: None,
            mounts: Vec::new(),
            read_only_root: false,
        },
    ];
    isolated.policy = ProfilePolicyConfig {
        mode: Some("auto".into()),
        allow_read_tools: Some(false),
        deny_tools: vec!["mcp__prod_rw__*".into()],
        ..ProfilePolicyConfig::default()
    };
    prefs.upsert_profile(&isolated).unwrap();

    let factory = Arc::new(RecordingDriverFactory::new());
    let storage = Arc::new(SqliteStorage::open(&session_db).expect("open db"));
    let acp_cfg = AcpBackendConfig {
        command: "mock-acp".into(),
        args: vec!["--acp".into()],
        auth_method: None,
        cwd: repo.clone(),
    };
    let mut deps = engine_deps_for_storage(
        storage as Arc<dyn SessionRepository>,
        repo.clone(),
        Some(acp_cfg),
    );
    deps.prefs = Some(prefs as Arc<dyn PreferenceRepository>);
    deps.agent_factory = Arc::clone(&factory) as Arc<dyn AgentDriverFactory>;
    deps.isolation_backends.insert(
        IsolationBackend::Host.into(),
        Arc::new(HostIsolatedConfigProvider::new()),
    );
    deps.policy = Some(
        Arc::new(PolicyGate::new(build_runtime_policy("auto", &repo)))
            as Arc<dyn PermissionPolicyPort>,
    );

    let engine = Arc::new(InProcessEngine::with_dependencies(deps).expect("engine"));
    engine.set_state_dir(state_dir.clone());
    engine.set_tool_approval_policy("auto");

    let def_root = engine
        .create_root_with_profile(Some("Default Root"), None, Some("default"))
        .await
        .expect("default root");
    let iso_root = engine
        .create_root_with_profile(Some("Isolated Root"), None, Some("isolated-host"))
        .await
        .expect("isolated root");

    engine
        .send_turn_for_thread(&def_root.thread_id, "hello default")
        .await
        .expect("default turn");
    engine
        .send_turn_for_thread(&iso_root.thread_id, "hello isolated")
        .await
        .expect("isolated turn");

    {
        let st = factory.state.lock().unwrap();
        assert_eq!(st.spawns.len(), 2, "distinct driver per isolated profile");
        let iso_spawn = st
            .spawns
            .iter()
            .find(|s| {
                s.env
                    .iter()
                    .any(|(k, v)| k == "GREIN_PROFILE" && v == "isolated-host")
            })
            .expect("isolated spawn config");
        assert!(iso_spawn
            .env
            .iter()
            .any(|(k, v)| k == "API_MODE" && v == "read_only"));
        assert!(iso_spawn
            .env
            .iter()
            .any(|(k, v)| k == "GREIN_V010_HOST_SECRET_TEST" && v == "secret-token-42"));
        assert!(iso_spawn
            .env_remove
            .iter()
            .any(|k| k == "GREIN_TEST_STRIP_VAR"));
        let mcp_path = iso_spawn
            .env
            .iter()
            .find(|(k, _)| k == "GREIN_MCP_CONFIG")
            .map(|(_, v)| PathBuf::from(v))
            .expect("GREIN_MCP_CONFIG env var");
        assert!(mcp_path.starts_with(state_dir.join("profiles").join("isolated-host")));
        let mcp_json: Value =
            serde_json::from_str(&std::fs::read_to_string(&mcp_path).expect("read mcp.json"))
                .expect("parse mcp.json");
        assert!(mcp_json["mcpServers"]["pg_ro"].is_object());
        assert_eq!(
            mcp_json["mcpServers"]["pg_ro"]["env"]["GREIN_V010_HOST_SECRET_TEST"],
            "secret-token-42"
        );
        assert_eq!(
            mcp_json["mcpServers"]["otel"]["url"],
            "https://otel.internal/mcp"
        );

        assert_eq!(st.new_sessions.len(), 2);
        assert_eq!(st.new_sessions[0].cwd, repo);
        assert_eq!(st.new_sessions[1].cwd, repo);
        assert!(st.new_sessions[0].mcp_servers.is_empty());
        assert_eq!(st.new_sessions[1].mcp_servers.len(), 2);
    }

    // Per-profile PolicyGate: isolated-host denies mcp__prod_rw__*, default auto-allows under mode=auto.
    factory.set_permission_tool(Some("mcp__prod_rw__drop_table"));
    engine
        .send_turn_for_thread(&def_root.thread_id, "perm default")
        .await
        .expect("perm default");
    engine
        .send_turn_for_thread(&iso_root.thread_id, "perm isolated")
        .await
        .expect("perm isolated");
    {
        let st = factory.state.lock().unwrap();
        assert_eq!(
            st.permission_responses,
            vec![("perm-1".into(), true), ("perm-1".into(), false)]
        );
    }

    // Also test read_tool on isolated-host (allow_read_tools = Some(false)) triggers prompt instead of auto-allow,
    // and live set_tool_approval_policy refreshes cached gates without restarting engine.
    factory.state.lock().unwrap().permission_responses.clear();
    engine.set_tool_approval_policy("ask");
    engine
        .send_turn_for_thread(&def_root.thread_id, "perm after ask")
        .await
        .expect("perm after ask");
    assert!(
        factory.state.lock().unwrap().permission_responses.is_empty(),
        "after set_tool_approval_policy(ask), default profile must prompt user instead of auto-approving"
    );

    engine.shutdown().await;
    std::env::remove_var("GREIN_V010_HOST_SECRET_TEST");
}

#[tokio::test]
async fn test_podman_isolation_pods_per_root_sidecars_ro_mounts_and_teardown() {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo = init_git_repo(&temp.path().join("repo"));
    let state_dir = temp.path().join("state");
    let prefs_db = temp.path().join("prefs.db");
    let session_db = temp.path().join("session.db");

    let prefs = Arc::new(UserPrefsStore::open(&prefs_db).expect("open prefs"));
    let mut pod_profile = make_profile("pod-dev");
    pod_profile.isolation = IsolationConfig {
        backend: IsolationBackend::Podman,
        isolate_host_config: true,
        podman: Some(PodmanProfileConfig {
            image: "ghcr.io/grein/dev:1".into(),
            network: "none".into(),
            workspace_mount: WorkspaceMountMode::ReadOnly,
            encapsulate_shell: false,
            auth_mounts: vec![MountSpec {
                source: "/host/auth".into(),
                target: "/home/agent/.auth".into(),
                read_only: true,
            }],
            extra_args: vec!["--pids-limit=64".into()],
        }),
    };
    pod_profile.mcp_servers = vec![McpServerConfig {
        name: "pg_sidecar".into(),
        transport: McpTransport::Container,
        command: Some("postgres-mcp".into()),
        args: vec!["--port=8080".into()],
        url: Some("http://127.0.0.1:8080/mcp".into()),
        headers: BTreeMap::new(),
        env: BTreeMap::new(),
        env_from_host: Vec::new(),
        image: Some("postgres:16-alpine".into()),
        network: None,
        mounts: Vec::new(),
        read_only_root: true,
    }];
    prefs.upsert_profile(&pod_profile).unwrap();

    let factory = Arc::new(RecordingDriverFactory::new());
    let container_rt = Arc::new(MockContainerRuntime::default());
    let storage = Arc::new(SqliteStorage::open(&session_db).expect("open db"));
    let acp_cfg = AcpBackendConfig {
        command: "mock-acp".into(),
        args: vec!["--stdio".into()],
        auth_method: None,
        cwd: repo.clone(),
    };
    let mut deps = engine_deps_for_storage(
        storage as Arc<dyn SessionRepository>,
        repo.clone(),
        Some(acp_cfg),
    );
    deps.prefs = Some(prefs as Arc<dyn PreferenceRepository>);
    deps.agent_factory = Arc::clone(&factory) as Arc<dyn AgentDriverFactory>;
    deps.isolation_backends.insert(
        IsolationBackend::Host.into(),
        Arc::new(HostIsolatedConfigProvider::with_container_runtime(
            Arc::clone(&container_rt) as Arc<dyn ContainerRuntimePort>,
        )),
    );
    deps.isolation_backends.insert(
        IsolationBackend::Podman.into(),
        Arc::new(PodmanPodIsolationProvider::new(
            Arc::clone(&container_rt) as Arc<dyn ContainerRuntimePort>
        )),
    );

    let engine = Arc::new(InProcessEngine::with_dependencies(deps).expect("engine"));
    engine.set_state_dir(state_dir.clone());

    let root_a = engine
        .create_root_with_profile(Some("Pod Root A"), None, Some("pod-dev"))
        .await
        .expect("pod root a");
    let root_b = engine
        .create_root_with_profile(Some("Pod Root B"), None, Some("pod-dev"))
        .await
        .expect("pod root b");

    engine
        .send_turn_for_thread(&root_a.thread_id, "turn in pod a")
        .await
        .expect("turn a");
    engine
        .send_turn_for_thread(&root_b.thread_id, "turn in pod b")
        .await
        .expect("turn b");

    let pod_names: Vec<String> = container_rt
        .ensured_pods
        .lock()
        .unwrap()
        .iter()
        .map(|p| p.name.clone())
        .collect();
    assert_eq!(pod_names.len(), 2, "each podman root gets its own pod");
    assert_ne!(pod_names[0], pod_names[1]);
    assert!(pod_names
        .iter()
        .all(|n| n.starts_with("grein-pod-pod-dev-")));
    assert!(container_rt
        .ensured_pods
        .lock()
        .unwrap()
        .iter()
        .all(|p| p.network == "none"));

    {
        let sidecars = container_rt.started_sidecars.lock().unwrap();
        assert_eq!(sidecars.len(), 2);
        assert!(sidecars.iter().all(|s| s.cap_drop_all && s.read_only_root));
        assert_eq!(sidecars[0].pod_name.as_deref(), Some(pod_names[0].as_str()));
        assert_eq!(sidecars[1].pod_name.as_deref(), Some(pod_names[1].as_str()));
    }

    for pod_name in &pod_names {
        let mcp_file = state_dir.join("pods").join(pod_name).join("mcp.json");
        assert!(mcp_file.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let parent_mode = std::fs::metadata(mcp_file.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(parent_mode, 0o700, "pod runtime dir must be private (0700)");
            let mode = std::fs::metadata(&mcp_file).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "pod mcp.json must be private (0600)");
        }
    }

    {
        let st = factory.state.lock().unwrap();
        assert_eq!(st.spawns.len(), 2);
        for (i, spawn) in st.spawns.iter().enumerate() {
            assert_eq!(spawn.command, "podman");
            assert!(spawn.args.contains(&"--cap-drop=ALL".to_string()));
            assert!(spawn.args.contains(&pod_names[i]));
            assert!(spawn
                .args
                .iter()
                .any(|a| a.ends_with(":/etc/grein/mcp.json:ro")));
            assert!(spawn.args.iter().any(|a| a.ends_with(":/workspace:ro")));
            assert!(spawn
                .args
                .iter()
                .any(|a| a == "/host/auth:/home/agent/.auth:ro"));
            assert!(spawn.args.contains(&"ghcr.io/grein/dev:1".to_string()));
        }
        assert_eq!(st.new_sessions[0].mcp_servers.len(), 1);
        assert!(matches!(
            &st.new_sessions[0].mcp_servers[0],
            AcpMcpServer::Http { name, url, .. } if name == "pg_sidecar" && url == "http://127.0.0.1:8080/mcp"
        ));
    }

    // Deleting root_a's ProfileRoot Group tears down ONLY pod_names[0].
    let meta = engine.thread_metadata().await.expect("meta");
    let root_a_group = meta
        .iter()
        .find(|m| m.thread_id == root_a.thread_id)
        .and_then(|m| m.parent_thread_id.as_deref())
        .expect("root_a ProfileRoot group")
        .to_string();
    let next_id = engine
        .delete_thread(&root_a_group)
        .await
        .expect("delete root_a group");
    assert_eq!(next_id, root_b.thread_id);
    assert_eq!(
        *container_rt.removed_pods.lock().unwrap(),
        vec![(pod_names[0].clone(), true)]
    );
    assert!(
        !state_dir
            .join("pods")
            .join(&pod_names[0])
            .join("mcp.json")
            .exists(),
        "teardown_scope must delete mcp.json"
    );

    // Engine drop tears down remaining pod_names[1] even without explicit shutdown().
    drop(engine);
    assert_eq!(
        *container_rt.removed_pods.lock().unwrap(),
        vec![(pod_names[0].clone(), true), (pod_names[1].clone(), true)]
    );
    assert!(
        !state_dir
            .join("pods")
            .join(&pod_names[1])
            .join("mcp.json")
            .exists(),
        "drop must delete remaining mcp.json"
    );
}

#[test]
fn test_isolation_providers_unit_container_mcp_and_rw_mounts() {
    let temp = tempfile::tempdir().expect("tempdir");
    let runtime = Arc::new(MockContainerRuntime::default());

    let host_provider = HostIsolatedConfigProvider::with_container_runtime(
        Arc::clone(&runtime) as Arc<dyn ContainerRuntimePort>
    );
    let mut host_prof = make_profile("host-container-mcp");
    host_prof.mcp_servers.push(McpServerConfig {
        name: "sqlite_ctr".into(),
        transport: McpTransport::Container,
        command: Some("mcp-sqlite".into()),
        args: vec!["--db".into(), "/data/app.db".into()],
        url: None,
        headers: BTreeMap::new(),
        env: BTreeMap::new(),
        env_from_host: Vec::new(),
        image: Some("mcp/sqlite:latest".into()),
        network: Some("none".into()),
        mounts: Vec::new(),
        read_only_root: true,
    });
    let host_prepared = host_provider
        .prepare_spawn(
            &host_prof,
            "scope-1",
            temp.path(),
            AcpSpawnConfig::new("agy", Vec::<String>::new()),
            &temp.path().join("state"),
        )
        .expect("host prepare_spawn");
    assert_eq!(host_prepared.pod_name, None);
    assert_eq!(host_prepared.mcp_servers.len(), 1);
    assert!(matches!(
        &host_prepared.mcp_servers[0],
        AcpMcpServer::Stdio { command, args, .. } if command == "podman" && args.contains(&"--cap-drop=ALL".to_string())
    ));

    let pod_provider =
        PodmanPodIsolationProvider::new(Arc::clone(&runtime) as Arc<dyn ContainerRuntimePort>);
    let mut pod_prof = make_profile("rw-pod");
    pod_prof.isolation = IsolationConfig {
        backend: IsolationBackend::Podman,
        isolate_host_config: true,
        podman: Some(PodmanProfileConfig {
            image: "ghcr.io/grein/rw:1".into(),
            network: "bridge".into(),
            workspace_mount: WorkspaceMountMode::ReadWrite,
            encapsulate_shell: false,
            auth_mounts: Vec::new(),
            extra_args: Vec::new(),
        }),
    };
    let pod_prepared = pod_provider
        .prepare_spawn(
            &pod_prof,
            "root-rw-1",
            temp.path(),
            AcpSpawnConfig::new("claude", Vec::<String>::new()),
            &temp.path().join("state"),
        )
        .expect("pod prepare_spawn");
    assert!(pod_prepared
        .spawn_config
        .args
        .iter()
        .any(|a| a.ends_with(":/workspace:rw")));
    pod_provider
        .teardown_scope("root-rw-1")
        .expect("teardown scope");
    assert_eq!(runtime.removed_pods.lock().unwrap().len(), 1);
    assert!(!temp
        .path()
        .join("state")
        .join("pods")
        .join(grein_workspace::sanitize_pod_name("rw-pod", "root-rw-1"))
        .join("mcp.json")
        .exists());
}

#[test]
fn test_host_container_mcp_avoids_key_value_args_and_pod_rollback_cleans_up_on_sidecar_err() {
    use grein_workspace::ContainerError;

    struct FailingSidecarRuntime {
        ensured: Mutex<Vec<String>>,
        removed: Mutex<Vec<String>>,
    }

    impl ContainerRuntimePort for FailingSidecarRuntime {
        fn runtime_name(&self) -> &str {
            "podman-fail"
        }
        fn check_availability(&self) -> ContainerRuntimeStatus {
            unreachable!()
        }
        fn ensure_pod(&self, spec: &PodSpec) -> Result<String, ContainerError> {
            self.ensured.lock().unwrap().push(spec.name.clone());
            Ok(spec.name.clone())
        }
        fn start_sidecar(&self, _spec: &ContainerRunSpec) -> Result<String, ContainerError> {
            Err(ContainerError::CommandFailed {
                command: "podman run".into(),
                code: 125,
                stderr: "sidecar failed".into(),
            })
        }
        fn build_stdio_command(
            &self,
            _spec: &ContainerRunSpec,
        ) -> Result<(String, Vec<String>), ContainerError> {
            unreachable!()
        }
        fn build_exec_command(
            &self,
            _spec: &ContainerExecSpec,
        ) -> Result<(String, Vec<String>), ContainerError> {
            unreachable!()
        }
        fn remove_pod(&self, pod_name: &str, _force: bool) -> Result<(), ContainerError> {
            self.removed.lock().unwrap().push(pod_name.to_string());
            Ok(())
        }
        fn list_managed_pods(&self) -> Result<Vec<PodInfo>, ContainerError> {
            Ok(Vec::new())
        }
    }

    let temp = tempfile::tempdir().expect("tempdir");
    let real_podman = Arc::new(grein_workspace::PodmanCliRuntime::new());
    let host_provider = HostIsolatedConfigProvider::with_container_runtime(real_podman);
    let mut prof = make_profile("secret-host");
    prof.mcp_servers.push(McpServerConfig {
        name: "ctr".into(),
        transport: McpTransport::Container,
        command: Some("mcp-srv".into()),
        args: Vec::new(),
        url: None,
        headers: BTreeMap::new(),
        env: BTreeMap::from([("API_TOKEN".into(), "super-secret-value".into())]),
        env_from_host: Vec::new(),
        image: Some("ghcr.io/grein/mcp:1".into()),
        network: Some("none".into()),
        mounts: Vec::new(),
        read_only_root: true,
    });
    let prepared = host_provider
        .prepare_spawn(
            &prof,
            "s1",
            temp.path(),
            AcpSpawnConfig::new("agy", Vec::<String>::new()),
            &temp.path().join("state"),
        )
        .expect("prepare");
    match &prepared.mcp_servers[0] {
        AcpMcpServer::Stdio { args, env, .. } => {
            assert!(
                !args.iter().any(|a| a.contains("super-secret-value")),
                "podman argv must not contain secret values: {args:?}"
            );
            assert!(args.windows(2).any(|w| w == ["-e", "API_TOKEN"]));
            assert!(env
                .iter()
                .any(|e| e.name == "API_TOKEN" && e.value == "super-secret-value"));
        }
        other => panic!("expected Stdio, got {other:?}"),
    }

    let fail_rt = Arc::new(FailingSidecarRuntime {
        ensured: Mutex::new(Vec::new()),
        removed: Mutex::new(Vec::new()),
    });
    let pod_provider =
        PodmanPodIsolationProvider::new(Arc::clone(&fail_rt) as Arc<dyn ContainerRuntimePort>);
    let mut pod_prof = make_profile("rollback-pod");
    pod_prof.isolation = IsolationConfig {
        backend: IsolationBackend::Podman,
        isolate_host_config: true,
        podman: Some(PodmanProfileConfig {
            image: "ghcr.io/grein/dev:1".into(),
            network: "none".into(),
            workspace_mount: WorkspaceMountMode::ReadOnly,
            encapsulate_shell: false,
            auth_mounts: Vec::new(),
            extra_args: Vec::new(),
        }),
    };
    pod_prof.mcp_servers.push(McpServerConfig {
        name: "bad_sidecar".into(),
        transport: McpTransport::Container,
        command: None,
        args: Vec::new(),
        url: Some("http://127.0.0.1:8080".into()),
        headers: BTreeMap::new(),
        env: BTreeMap::new(),
        env_from_host: Vec::new(),
        image: Some("ghcr.io/grein/sidecar:1".into()),
        network: Some("none".into()),
        mounts: Vec::new(),
        read_only_root: true,
    });
    let state_dir = temp.path().join("pod-state");
    let err = pod_provider
        .prepare_spawn(
            &pod_prof,
            "scope-rollback",
            temp.path(),
            AcpSpawnConfig::new("claude", Vec::<String>::new()),
            &state_dir,
        )
        .expect_err("sidecar failure must fail prepare_spawn");
    assert!(err.contains("sidecar failed"));
    let expected_pod = grein_workspace::sanitize_pod_name("rollback-pod", "scope-rollback");
    assert_eq!(
        fail_rt.removed.lock().unwrap().as_slice(),
        &[expected_pod.as_str()]
    );
    assert!(
        !state_dir
            .join("pods")
            .join(&expected_pod)
            .join("mcp.json")
            .exists(),
        "rollback guard must remove mcp.json"
    );
    assert_eq!(pod_provider.pod_name_for_scope("scope-rollback"), None);
}

#[tokio::test]
async fn test_multi_workspace_default_profile_honors_local_policy_and_updates_default() {
    let temp = tempfile::tempdir().expect("tempdir");
    let ws_a = init_git_repo(&temp.path().join("ws_a"));
    let ws_b = init_git_repo(&temp.path().join("ws_b"));

    std::fs::create_dir_all(ws_b.join(".grein")).expect("mkdir .grein");
    std::fs::write(
        ws_b.join(".grein/policy.toml"),
        "deny_tools = [\"mcp__ws_b_danger__*\"]\n",
    )
    .expect("write ws_b policy.toml");

    let prefs_db = temp.path().join("prefs.db");
    let prefs = Arc::new(UserPrefsStore::open(&prefs_db).expect("open prefs"));
    let work_prof = make_profile("work");
    prefs.upsert_profile(&work_prof).expect("upsert work");

    let session_db = temp.path().join("session.db");
    let storage = Arc::new(SqliteStorage::open(&session_db).expect("open db"));
    let mut deps =
        engine_deps_for_storage(storage as Arc<dyn SessionRepository>, ws_a.clone(), None);
    deps.prefs = Some(prefs as Arc<dyn PreferenceRepository>);
    deps.policy = Some(
        Arc::new(PolicyGate::new(build_runtime_policy("safe", &ws_a)))
            as Arc<dyn PermissionPolicyPort>,
    );
    deps.profile_name = Some("default".to_string());

    let engine = InProcessEngine::with_dependencies(deps).expect("engine");
    // Open a root in ws_b under default profile; Focus workspace locates descendant threads under root group.
    let root_b = engine
        .create_root_with_profile(
            Some("Root B"),
            Some(ws_b.to_str().unwrap()),
            Some("default"),
        )
        .await
        .expect("root b");

    let child_branch = engine
        .fork_thread_with_title(Some(&root_b.thread_id), Some("nested-branch"))
        .await
        .expect("fork");
    let _ = engine
        .delete_thread(&root_b.thread_id)
        .await
        .expect("delete root_b agent");
    let focused_descendant = engine
        .focus_or_create_workspace_for_mode_and_profile(&ws_b, ThreadKind::Agent, Some("default"))
        .await
        .expect("focus descendant");
    assert_eq!(focused_descendant.0.to_string(), child_branch.thread_id);

    // set_default_profile clears startup_profile_name override so ensure_main_thread uses "work".
    engine
        .set_default_profile("work")
        .await
        .expect("set default profile");
    let main = engine.ensure_main_thread().await.expect("ensure main");
    let meta = engine.thread_metadata().await.expect("meta");
    let main_meta = meta
        .iter()
        .find(|m| m.thread_id == main.thread_id)
        .expect("main meta");
    assert_eq!(main_meta.profile_id.as_deref(), Some("work"));
}
