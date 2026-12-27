use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use grein_acp::{
    AcpInitializeResult, AcpSessionInfo, AcpSpawnConfig, AcpUsage, AgentDriver, AgentDriverError,
    AgentDriverFactory, DriverEvent,
};
use grein_cli::bootstrap::adapter::{EngineClientPort, InitialSessionMode, LazyPrefsRepository};
use grein_cli::bootstrap::{engine_deps_for_storage, in_memory_engine};
use grein_cli::daemon::run_daemon_with_engine;
use grein_cli::engine::{
    dispatch_json_rpc, AcpBackendConfig, AgentTurnPort, EngineClient, EngineError, InProcessEngine,
    TerminalPtyUseCasePort, ThreadUseCasePort, UnixSocketEngineClient, WorktreeUseCasePort,
};
use grein_cli::subagent_watch::NoopSubagentObserver;
use grein_core::model::ThreadKind;
use grein_core::port::dto::{
    ContextUsage, PlanEntry, PlanEntryStatus, SubagentStatus, TuiEngineEvent,
};
use grein_core::storage::sqlite::SqliteStorage;
use grein_tui::engine_port::TuiEnginePort;
use grein_workspace::git_status::RepoGitStatus;
use grein_workspace::port::GitInspectorPort;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio::time::timeout;

struct StubDriver {
    running: AtomicBool,
    session_seq: AtomicU32,
    new_session_count: AtomicUsize,
    subscribers: Mutex<HashMap<String, mpsc::UnboundedSender<DriverEvent>>>,
}

impl StubDriver {
    fn new() -> Self {
        Self {
            running: AtomicBool::new(true),
            session_seq: AtomicU32::new(1),
            new_session_count: AtomicUsize::new(0),
            subscribers: Mutex::new(HashMap::new()),
        }
    }

    fn emit(&self, session_id: &str, event: DriverEvent) {
        if let Some(tx) = self.subscribers.lock().unwrap().get(session_id) {
            let _ = tx.send(event);
        }
    }
}

#[async_trait]
impl AgentDriver for StubDriver {
    fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    async fn initialize(&self) -> Result<AcpInitializeResult, AgentDriverError> {
        Ok(AcpInitializeResult {
            protocol_version: 1,
            agent_name: Some("claude-stub".into()),
            agent_version: Some("1.0".into()),
            supports_system_prompt_append: true,
            supports_image_prompts: false,
            load_session: false,
            session_capabilities: Default::default(),
            mcp_capabilities: None,
            auth_method_ids: Vec::new(),
        })
    }

    async fn authenticate(&self, _method_id: &str) -> Result<(), AgentDriverError> {
        Ok(())
    }

    async fn new_session(
        &self,
        _cwd: &Path,
        _system_prompt_append: Option<&str>,
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        self.new_session_count.fetch_add(1, Ordering::SeqCst);
        let seq = self.session_seq.fetch_add(1, Ordering::Relaxed);
        Ok(AcpSessionInfo {
            session_id: format!("claude-sess-{seq}"),
            current_model_id: Some("claude-sonnet".into()),
            current_mode_id: Some("default".into()),
            available_models: Vec::new(),
            available_modes: Vec::new(),
            config_options: Vec::new(),
            available_commands: Vec::new(),
        })
    }

    async fn send_prompt(
        &self,
        session_id: &str,
        _prompt: &str,
    ) -> Result<mpsc::UnboundedReceiver<DriverEvent>, AgentDriverError> {
        Ok(self.subscribe_session(session_id))
    }

    async fn respond_permission(
        &self,
        _request_id: Value,
        _option_id: Option<&str>,
    ) -> Result<(), AgentDriverError> {
        Ok(())
    }

    async fn cancel_session(&self, _session_id: &str) -> Result<(), AgentDriverError> {
        Ok(())
    }

    async fn close_session(&self, _session_id: &str) -> Result<(), AgentDriverError> {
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

    async fn submit_prompt(&self, session_id: &str, prompt: &str) -> Result<(), AgentDriverError> {
        match prompt {
            "TODO_AND_TASKS_TURN_1" => {
                self.emit(
                    session_id,
                    DriverEvent::ToolCall {
                        session_id: session_id.to_string(),
                        tool_call_id: "tc-todo-1".into(),
                        name: String::new(),
                        title: "TodoWrite".into(),
                        args: Value::Null,
                        status: "pending".into(),
                        kind: None,
                        claude_tool_name: Some("TodoWrite".into()),
                        raw_input: Some(json!({
                            "todos": [
                                {"content": "Audit schema", "status": "completed", "priority": "high"},
                                {"content": "Wire handlers", "status": "in_progress"}
                            ]
                        })),
                        parent_tool_use_id: None,
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::ToolCall {
                        session_id: session_id.to_string(),
                        tool_call_id: "tc-task-1".into(),
                        name: String::new(),
                        title: "Create task".into(),
                        args: Value::Null,
                        status: "pending".into(),
                        kind: None,
                        claude_tool_name: Some("TaskCreate".into()),
                        raw_input: Some(
                            json!({"subject": "Write unit tests", "priority": "medium"}),
                        ),
                        parent_tool_use_id: None,
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::ToolCallUpdate {
                        session_id: session_id.to_string(),
                        tool_call_id: "tc-task-1".into(),
                        name: String::new(),
                        title: None,
                        status: "completed".into(),
                        output: "Task #1 created".into(),
                        kind: None,
                        claude_tool_name: Some("TaskCreate".into()),
                        raw_input: Some(
                            json!({"subject": "Write unit tests", "priority": "medium"}),
                        ),
                        parent_tool_use_id: None,
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::ToolCall {
                        session_id: session_id.to_string(),
                        tool_call_id: "tc-task-2".into(),
                        name: String::new(),
                        title: "Create temp task".into(),
                        args: Value::Null,
                        status: "pending".into(),
                        kind: None,
                        claude_tool_name: Some("TaskCreate".into()),
                        raw_input: Some(json!({"subject": "Scratch task"})),
                        parent_tool_use_id: None,
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::ToolCall {
                        session_id: session_id.to_string(),
                        tool_call_id: "tc-upd-del".into(),
                        name: String::new(),
                        title: "Delete scratch task".into(),
                        args: Value::Null,
                        status: "pending".into(),
                        kind: None,
                        claude_tool_name: Some("TaskUpdate".into()),
                        raw_input: Some(json!({"taskId": "2", "status": "deleted"})),
                        parent_tool_use_id: None,
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::PromptCompleted {
                        session_id: session_id.to_string(),
                        stop_reason: "end_turn".into(),
                        usage: None,
                    },
                );
            }
            "TODO_AND_TASKS_TURN_2" => {
                self.emit(
                    session_id,
                    DriverEvent::ToolCall {
                        session_id: session_id.to_string(),
                        tool_call_id: "tc-upd-1".into(),
                        name: "TaskUpdate".into(),
                        title: "Complete unit tests".into(),
                        args: json!({"taskId": "1", "status": "completed"}),
                        status: "pending".into(),
                        kind: None,
                        claude_tool_name: Some("TaskUpdate".into()),
                        raw_input: None,
                        parent_tool_use_id: None,
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::ToolCall {
                        session_id: session_id.to_string(),
                        tool_call_id: "tc-todo-2".into(),
                        name: "TodoWrite".into(),
                        title: "Update todos".into(),
                        args: Value::Null,
                        status: "pending".into(),
                        kind: None,
                        claude_tool_name: Some("TodoWrite".into()),
                        raw_input: Some(json!({
                            "todos": [
                                {"content": "Audit schema", "status": "completed", "priority": "high"},
                                {"content": "Wire handlers", "status": "cancelled"}
                            ]
                        })),
                        parent_tool_use_id: None,
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::PromptCompleted {
                        session_id: session_id.to_string(),
                        stop_reason: "end_turn".into(),
                        usage: None,
                    },
                );
            }
            "DESCRIPTION_AND_USAGE" => {
                self.emit(
                    session_id,
                    DriverEvent::ToolCall {
                        session_id: session_id.to_string(),
                        tool_call_id: "tc-bash-desc".into(),
                        name: "Bash".into(),
                        title: "cargo test --workspace".into(),
                        args: json!({"command": "cargo test --workspace"}),
                        status: "pending".into(),
                        kind: Some("execute".into()),
                        claude_tool_name: Some("Bash".into()),
                        raw_input: Some(json!({
                            "command": "cargo test --workspace",
                            "description": "Run workspace test suite"
                        })),
                        parent_tool_use_id: None,
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::ToolCallUpdate {
                        session_id: session_id.to_string(),
                        tool_call_id: "tc-bash-desc".into(),
                        name: "Bash".into(),
                        title: None,
                        status: "completed".into(),
                        output: "ok".into(),
                        kind: None,
                        claude_tool_name: Some("Bash".into()),
                        raw_input: None,
                        parent_tool_use_id: None,
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::UsageUpdate {
                        session_id: session_id.to_string(),
                        used: 12_000,
                        size: 200_000,
                        parent_tool_use_id: None,
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::PromptCompleted {
                        session_id: session_id.to_string(),
                        stop_reason: "end_turn".into(),
                        usage: Some(AcpUsage {
                            input_tokens: 10_000,
                            output_tokens: 500,
                            cached_read_tokens: 4_000,
                            cached_write_tokens: 1_000,
                            thought_tokens: 0,
                            total_tokens: 15_500,
                        }),
                    },
                );
            }
            "CLAUDE_SUBAGENT_FOREGROUND" => {
                self.emit(
                    session_id,
                    DriverEvent::ToolCall {
                        session_id: session_id.to_string(),
                        tool_call_id: "tc-sub-1".into(),
                        name: "Agent".into(),
                        title: "Agent".into(),
                        args: Value::Null,
                        status: "pending".into(),
                        kind: Some("think".into()),
                        claude_tool_name: Some("Agent".into()),
                        raw_input: Some(json!({
                            "description": "Inspect auth module",
                            "subagent_type": "Explore",
                            "prompt": "Find auth files"
                        })),
                        parent_tool_use_id: None,
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::ToolCall {
                        session_id: session_id.to_string(),
                        tool_call_id: "tc-child-1".into(),
                        name: "Bash".into(),
                        title: "rg auth".into(),
                        args: Value::Null,
                        status: "pending".into(),
                        kind: Some("execute".into()),
                        claude_tool_name: Some("Bash".into()),
                        raw_input: Some(json!({
                            "command": "rg auth src/",
                            "description": "Search auth references"
                        })),
                        parent_tool_use_id: Some("tc-sub-1".into()),
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::ToolCallUpdate {
                        session_id: session_id.to_string(),
                        tool_call_id: "tc-child-1".into(),
                        name: "Bash".into(),
                        title: None,
                        status: "completed".into(),
                        output: "src/auth.rs".into(),
                        kind: None,
                        claude_tool_name: Some("Bash".into()),
                        raw_input: None,
                        parent_tool_use_id: Some("tc-sub-1".into()),
                    },
                );
                // Also verify single-active-subagent fallback with a non-matching parent_tool_use_id
                self.emit(
                    session_id,
                    DriverEvent::ToolCall {
                        session_id: session_id.to_string(),
                        tool_call_id: "tc-child-2".into(),
                        name: "Read".into(),
                        title: "Read src/auth.rs".into(),
                        args: json!({"file_path": "src/auth.rs"}),
                        status: "pending".into(),
                        kind: None,
                        claude_tool_name: Some("Read".into()),
                        raw_input: None,
                        parent_tool_use_id: Some("claude-internal-id".into()),
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::ToolCallUpdate {
                        session_id: session_id.to_string(),
                        tool_call_id: "tc-sub-1".into(),
                        name: "Agent".into(),
                        title: None,
                        status: "completed".into(),
                        output: "Found auth in src/auth.rs".into(),
                        kind: None,
                        claude_tool_name: Some("Agent".into()),
                        raw_input: None,
                        parent_tool_use_id: None,
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::PromptCompleted {
                        session_id: session_id.to_string(),
                        stop_reason: "end_turn".into(),
                        usage: None,
                    },
                );
            }
            "CLAUDE_SUBAGENT_BACKGROUND" => {
                self.emit(
                    session_id,
                    DriverEvent::ToolCall {
                        session_id: session_id.to_string(),
                        tool_call_id: "tc-sub-bg".into(),
                        name: "Task".into(),
                        title: "Task".into(),
                        args: Value::Null,
                        status: "pending".into(),
                        kind: None,
                        claude_tool_name: Some("Task".into()),
                        raw_input: Some(json!({
                            "name": "bg-worker",
                            "subagent_type": "general-purpose",
                            "run_in_background": true
                        })),
                        parent_tool_use_id: None,
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::ToolCallUpdate {
                        session_id: session_id.to_string(),
                        tool_call_id: "tc-sub-bg".into(),
                        name: "Task".into(),
                        title: None,
                        status: "completed".into(),
                        output: "Launched in background".into(),
                        kind: None,
                        claude_tool_name: Some("Task".into()),
                        raw_input: None,
                        parent_tool_use_id: None,
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::PromptCompleted {
                        session_id: session_id.to_string(),
                        stop_reason: "end_turn".into(),
                        usage: None,
                    },
                );
            }
            _ => {
                self.emit(
                    session_id,
                    DriverEvent::PromptCompleted {
                        session_id: session_id.to_string(),
                        stop_reason: "end_turn".into(),
                        usage: None,
                    },
                );
            }
        }
        Ok(())
    }

    async fn shutdown(&self) -> Result<(), AgentDriverError> {
        self.running.store(false, Ordering::SeqCst);
        Ok(())
    }
}

struct StubDriverFactory(Arc<StubDriver>);

#[async_trait]
impl AgentDriverFactory for StubDriverFactory {
    async fn spawn(
        &self,
        _config: &AcpSpawnConfig,
    ) -> Result<Arc<dyn AgentDriver>, AgentDriverError> {
        Ok(Arc::clone(&self.0) as Arc<dyn AgentDriver>)
    }
}

struct CountingGitInspector {
    remote_calls: AtomicUsize,
}

impl CountingGitInspector {
    fn new() -> Self {
        Self {
            remote_calls: AtomicUsize::new(0),
        }
    }
}

impl GitInspectorPort for CountingGitInspector {
    fn resolve_primary_repo_root(&self, _path: &Path) -> Option<PathBuf> {
        None
    }
    fn resolve_worktree_toplevel(&self, _path: &Path) -> Option<PathBuf> {
        None
    }
    fn inspect_git_status(&self, _path: &Path) -> Option<RepoGitStatus> {
        Some(RepoGitStatus {
            branch: Some("main".to_string()),
            dirty_count: 1,
            is_worktree: false,
            added_lines: 0,
            deleted_lines: 0,
        })
    }
    fn list_workspace_files(&self, _root: &Path, _max_entries: usize) -> Vec<String> {
        Vec::new()
    }
    fn remote_org_repo(&self, _path: &Path) -> Option<String> {
        self.remote_calls.fetch_add(1, Ordering::SeqCst);
        Some("acme/grein".to_string())
    }
}

#[tokio::test]
async fn test_thread_kind_group_lifecycle_guards_rpc_and_hydration() {
    let temp = tempfile::tempdir().expect("tempdir");
    let storage = Arc::new(SqliteStorage::in_memory().expect("sqlite"));
    let driver = Arc::new(StubDriver::new());
    let acp_cfg = AcpBackendConfig {
        command: "claude-stub".into(),
        args: Vec::new(),
        auth_method: None,
        cwd: temp.path().to_path_buf(),
    };
    let mut deps = engine_deps_for_storage(storage, temp.path().to_path_buf(), Some(acp_cfg));
    deps.agent_factory = Arc::new(StubDriverFactory(Arc::clone(&driver)));

    let engine = Arc::new(InProcessEngine::with_dependencies(deps).expect("engine"));
    let mut rx = engine.subscribe_tui_events();

    // 1. Create a Group as the very first thread
    let group = engine
        .create_group(Some("Backend Group"), None)
        .await
        .expect("create_group");
    assert_eq!(group.custom_name.as_deref(), Some("Backend Group"));

    let mut events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        events.push(ev);
    }
    assert!(events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::ThreadCreated { thread } if thread.id == group.thread_id
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::ThreadMetadataUpdated { meta }
            if meta.iter().any(|m| m.thread_id == group.thread_id && m.kind == ThreadKind::Group)
    )));

    // 2. Guards: Group never runs ACP, PTY, prompt, fork, merge, worktree, or provider switch
    assert!(matches!(
        engine.send_turn_for_thread(&group.thread_id, "hi").await,
        Err(EngineError::InvalidParams(_))
    ));
    assert!(matches!(
        engine
            .fork_thread_with_title(Some(&group.thread_id), Some("x"))
            .await,
        Err(EngineError::InvalidParams(_))
    ));
    assert!(matches!(
        engine.pty_write(&group.thread_id, b"ls\n".to_vec()).await,
        Err(EngineError::InvalidParams(_))
    ));
    assert!(matches!(
        engine.ensure_thread_worktree(&group.thread_id).await,
        Err(EngineError::InvalidParams(_))
    ));
    assert!(matches!(
        engine
            .switch_thread_worktree(&group.thread_id, &temp.path().to_string_lossy())
            .await,
        Err(EngineError::InvalidParams(_))
    ));
    assert!(matches!(
        engine
            .set_agent_config(&group.thread_id, "mode", "code", false)
            .await,
        Err(EngineError::InvalidParams(_))
    ));
    assert!(matches!(
        engine
            .switch_thread_provider(&group.thread_id, "default")
            .await,
        Err(EngineError::InvalidParams(_))
    ));
    let opts = engine
        .agent_options(&group.thread_id)
        .await
        .expect("agent_options on group returns empty");
    assert!(opts.config_options.is_empty());
    assert_eq!(
        driver.new_session_count.load(Ordering::SeqCst),
        0,
        "Group must never start an ACP session"
    );

    // 3. Create child Agent & child Terminal inside Group
    let child_agent = engine
        .create_agent_thread(Some("Worker 1"), None, Some(&group.thread_id), None)
        .await
        .expect("child agent in group");
    let child_term = engine
        .create_terminal(Some(&group.thread_id), Some("Shell 1"), None, 24, 80)
        .await
        .expect("child terminal in group");
    assert!(matches!(
        engine.merge_thread(&child_agent.thread_id).await,
        Err(EngineError::InvalidParams(_))
    ));
    assert!(matches!(
        engine
            .merge_thread_with_summary(&group.thread_id, Some(&child_agent.thread_id), None)
            .await,
        Err(EngineError::InvalidParams(_))
    ));

    let meta = engine.thread_metadata().await.expect("meta");
    let agent_meta = meta
        .iter()
        .find(|m| m.thread_id == child_agent.thread_id)
        .expect("child agent meta");
    assert_eq!(
        agent_meta.parent_thread_id.as_deref(),
        Some(group.thread_id.as_str())
    );
    assert_eq!(agent_meta.inherited_turn_count, 0);
    assert_eq!(agent_meta.kind, ThreadKind::Agent);
    let term_meta = meta
        .iter()
        .find(|m| m.thread_id == child_term.thread_id)
        .expect("child term meta");
    assert_eq!(
        term_meta.parent_thread_id.as_deref(),
        Some(group.thread_id.as_str())
    );
    assert_eq!(term_meta.kind, ThreadKind::Terminal);

    // 4. JSON-RPC dispatch and UnixSocketEngineClient over daemon
    let rpc_resp = dispatch_json_rpc(
        engine.as_ref(),
        &json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "session.create_group",
            "params": {"title": "RPC Group", "parent_thread_id": group.thread_id}
        })
        .to_string(),
    )
    .await;
    let rpc_val: Value = serde_json::from_str(&rpc_resp).expect("rpc json");
    let rpc_group_id = rpc_val["result"]["thread_id"]
        .as_str()
        .expect("rpc group thread_id")
        .to_string();

    let sock_path = temp.path().join("group.sock");
    let dyn_engine: Arc<dyn grein_cli::engine::GreinEngine> = engine.clone();
    let server = tokio::spawn(run_daemon_with_engine(sock_path.clone(), dyn_engine));
    for _ in 0..50 {
        if sock_path.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let sock_client = UnixSocketEngineClient::connect(&sock_path)
        .await
        .expect("connect");
    let sock_group = sock_client
        .create_group(Some("Socket Group"), None)
        .await
        .expect("socket create_group");
    assert_eq!(sock_group.custom_name.as_deref(), Some("Socket Group"));
    server.abort();

    // 5. EngineClientPort::create_group & hydrate_session skips Group as active_thread_id
    let port = EngineClientPort::new_with_mode_and_prefs(
        EngineClient::in_process(Arc::clone(&engine)),
        InitialSessionMode::Agent,
        Arc::new(LazyPrefsRepository::for_path(None)),
    );
    let via_port = port
        .create_group(Some("Port Group"), None)
        .await
        .expect("port create_group");
    assert_eq!(via_port.custom_name.as_deref(), Some("Port Group"));
    let hydrated = port.hydrate_session().await.expect("hydrate");
    assert_ne!(
        hydrated.active_thread_id, group.thread_id,
        "hydrate_session must not select a Group thread as active when non-group threads exist"
    );
    assert_eq!(hydrated.active_thread_id, child_agent.thread_id);

    // 6. Deleting a root Group when another root exists returns non-group next_active_thread_id;
    // deleting a nested Group cascades to its children cleanly.
    let nested_group = engine
        .create_group(Some("Nested Group"), Some(&group.thread_id))
        .await
        .expect("nested group");
    let nested_child = engine
        .create_agent_thread(
            Some("Nested Worker"),
            None,
            Some(&nested_group.thread_id),
            None,
        )
        .await
        .expect("nested child");
    let next_nested = engine
        .delete_thread(&nested_group.thread_id)
        .await
        .expect("delete nested group");
    assert_ne!(next_nested, rpc_group_id);
    let after_nested_meta = engine
        .thread_metadata()
        .await
        .expect("meta after nested delete");
    assert!(
        !after_nested_meta
            .iter()
            .any(|m| m.thread_id == nested_group.thread_id),
        "nested group must be deleted"
    );
    assert!(
        !after_nested_meta
            .iter()
            .any(|m| m.thread_id == nested_child.thread_id),
        "nested child must be cascade-deleted with nested group"
    );

    let other_root = engine.create_root_thread(None).await.expect("other root");
    let next_id = engine
        .delete_thread(&group.thread_id)
        .await
        .expect("delete group");
    assert_eq!(next_id, other_root.thread_id);
    assert_ne!(next_id, rpc_group_id);
    assert_ne!(next_id, sock_group.thread_id);

    engine.shutdown().await;
}

#[tokio::test]
async fn test_claude_task_tracker_description_usage_and_git_remote_cache() {
    let temp = tempfile::tempdir().expect("tempdir");
    let storage = Arc::new(SqliteStorage::in_memory().expect("sqlite"));
    let driver = Arc::new(StubDriver::new());
    let git_inspector = Arc::new(CountingGitInspector::new());
    let acp_cfg = AcpBackendConfig {
        command: "claude-stub".into(),
        args: Vec::new(),
        auth_method: None,
        cwd: temp.path().to_path_buf(),
    };
    let mut deps = engine_deps_for_storage(storage, temp.path().to_path_buf(), Some(acp_cfg));
    deps.agent_factory = Arc::new(StubDriverFactory(Arc::clone(&driver)));
    deps.git_inspector = Arc::clone(&git_inspector) as Arc<dyn GitInspectorPort>;

    let engine = Arc::new(InProcessEngine::with_dependencies(deps).expect("engine"));
    let main = engine.ensure_main_thread().await.expect("main");
    let mut rx = engine.subscribe_tui_events();

    // 1. Cached git_remote & root cwd == None preserved
    let meta1 = engine.thread_metadata().await.expect("meta1");
    let meta2 = engine.thread_metadata().await.expect("meta2");
    let main_meta1 = meta1
        .iter()
        .find(|m| m.thread_id == main.thread_id)
        .expect("main meta1");
    let main_meta2 = meta2
        .iter()
        .find(|m| m.thread_id == main.thread_id)
        .expect("main meta2");
    assert_eq!(main_meta1.git_remote.as_deref(), Some("acme/grein"));
    assert_eq!(main_meta1.cwd, None);
    assert_eq!(main_meta2.git_remote.as_deref(), Some("acme/grein"));
    assert_eq!(
        git_inspector.remote_calls.load(Ordering::SeqCst),
        1,
        "remote_org_repo must be cached across thread_metadata calls"
    );

    // 2. Turn 1: TodoWrite + TaskCreate + TaskCreate + TaskUpdate(deleted)
    engine
        .send_turn_for_thread(&main.thread_id, "TODO_AND_TASKS_TURN_1")
        .await
        .expect("turn 1");

    let metas_after_t1 = engine.agent_metadata().await.expect("agent_metadata t1");
    assert_eq!(
        metas_after_t1[0].plan_entries,
        vec![
            PlanEntry {
                content: "Audit schema".into(),
                status: PlanEntryStatus::Completed,
                priority: Some("high".into()),
            },
            PlanEntry {
                content: "Wire handlers".into(),
                status: PlanEntryStatus::InProgress,
                priority: None,
            },
            PlanEntry {
                content: "Write unit tests".into(),
                status: PlanEntryStatus::Pending,
                priority: Some("medium".into()),
            },
        ]
    );

    // 3. Turn 2: Active entries preserved across new turn; TaskUpdate + TodoWrite cancelled
    engine
        .send_turn_for_thread(&main.thread_id, "TODO_AND_TASKS_TURN_2")
        .await
        .expect("turn 2");

    let metas_after_t2 = engine.agent_metadata().await.expect("agent_metadata t2");
    assert_eq!(
        metas_after_t2[0].plan_entries,
        vec![
            PlanEntry {
                content: "Audit schema".into(),
                status: PlanEntryStatus::Completed,
                priority: Some("high".into()),
            },
            PlanEntry {
                content: "Wire handlers".into(),
                status: PlanEntryStatus::Skipped,
                priority: None,
            },
        ]
    );

    // 4. Turn 3: All previous entries were terminal (Completed/Skipped), so Turn 3 clears them;
    //    also verify description-preferred summary and ContextUsage updates.
    engine
        .send_turn_for_thread(&main.thread_id, "DESCRIPTION_AND_USAGE")
        .await
        .expect("turn 3");

    let metas_after_t3 = engine.agent_metadata().await.expect("agent_metadata t3");
    assert!(metas_after_t3[0].plan_entries.is_empty());
    assert_eq!(
        metas_after_t3[0].context_usage,
        Some(ContextUsage::new(12_000, 200_000))
    );

    let mut events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        events.push(ev);
    }
    assert!(events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::ToolInvoked { tool_name, summary: Some(s), .. }
            if tool_name == "Bash" && s == "Run workspace test suite"
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::ContextUsageUpdated { thread_id, usage }
            if thread_id == &main.thread_id && *usage == ContextUsage::new(12_000, 200_000)
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::TurnCompleted { thread_id, billed_tokens: Some(15_500) }
            if thread_id == &main.thread_id
    )));

    // 5. Hydrate emits ContextUsageUpdated
    let port = EngineClientPort::new_with_mode_and_prefs(
        EngineClient::in_process(Arc::clone(&engine)),
        InitialSessionMode::Agent,
        Arc::new(LazyPrefsRepository::for_path(None)),
    );
    let _ = port.hydrate_session().await.expect("hydrate");
    let mut port_rx = port.subscribe_events().await.expect("subscribe");
    let mut port_events = Vec::new();
    while let Ok(ev) = port_rx.try_recv() {
        port_events.push(ev);
    }
    assert!(port_events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::ContextUsageUpdated { thread_id, usage }
            if thread_id == &main.thread_id && *usage == ContextUsage::new(12_000, 200_000)
    )));

    engine.shutdown().await;
}

#[tokio::test]
async fn test_claude_subagent_tracking_parent_suppression_and_cleanup() {
    let temp = tempfile::tempdir().expect("tempdir");
    let storage = Arc::new(SqliteStorage::in_memory().expect("sqlite"));
    let driver = Arc::new(StubDriver::new());
    let acp_cfg = AcpBackendConfig {
        command: "claude-stub".into(),
        args: Vec::new(),
        auth_method: None,
        cwd: temp.path().to_path_buf(),
    };
    let mut deps = engine_deps_for_storage(storage, temp.path().to_path_buf(), Some(acp_cfg));
    deps.agent_factory = Arc::new(StubDriverFactory(Arc::clone(&driver)));
    deps.subagent_observer = Arc::new(NoopSubagentObserver::new());

    let engine = Arc::new(InProcessEngine::with_dependencies(deps).expect("engine"));
    engine.set_subagent_removal_delay(Duration::from_millis(40));
    let main = engine.ensure_main_thread().await.expect("main");
    let mut rx = engine.subscribe_tui_events();

    engine
        .send_turn_for_thread(&main.thread_id, "CLAUDE_SUBAGENT_FOREGROUND")
        .await
        .expect("foreground subagent turn");

    let mut events = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_millis(500);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match timeout(remaining, rx.recv()).await {
            Ok(Some(ev)) => {
                let is_completed = matches!(
                    ev,
                    TuiEngineEvent::SubagentUpdated { ref subagent, .. }
                        if subagent.id == "tc-sub-1" && subagent.status == SubagentStatus::Completed
                );
                events.push(ev);
                if is_completed {
                    break;
                }
            }
            _ => break,
        }
    }

    // No parent transcript pollution from child tool calls
    assert!(!events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::ToolInvoked { tool_call_id: Some(id), .. }
            if id == "tc-child-1" || id == "tc-child-2"
    )));
    assert!(!events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::ToolResult { tool_call_id: Some(id), .. }
            if id == "tc-child-1" || id == "tc-child-2"
    )));
    assert!(!events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::ToolProgress { tool_call_id: Some(id), .. }
            if id == "tc-child-1" || id == "tc-child-2"
    )));
    assert!(!events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::ToolActivityUpdated { tool_name: Some(name), .. }
            if name == "Bash" || name == "Read"
    )));

    // SubagentUpdated lifecycle: Running -> child activity updates -> Completed -> SubagentRemoved
    let sub_updates: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            TuiEngineEvent::SubagentUpdated { subagent, .. } if subagent.id == "tc-sub-1" => {
                Some(subagent.clone())
            }
            _ => None,
        })
        .collect();
    assert!(
        sub_updates.iter().any(|s| {
            s.status == SubagentStatus::Running
                && s.role == "Inspect auth module"
                && s.agent_type == "Explore"
        }),
        "expected initial Running SubagentUpdated: {sub_updates:?}"
    );
    assert!(
        sub_updates.iter().any(|s| {
            s.status == SubagentStatus::Running
                && s.activity
                    .as_deref()
                    .is_some_and(|a| a.contains("Search auth references"))
        }),
        "expected child tool activity update: {sub_updates:?}"
    );
    assert!(
        sub_updates.iter().any(|s| {
            s.status == SubagentStatus::Running
                && s.activity
                    .as_deref()
                    .is_some_and(|a| a.contains("Read src/auth.rs") || a.contains("src/auth.rs"))
        }),
        "expected single-active fallback child activity update: {sub_updates:?}"
    );
    assert!(
        sub_updates
            .iter()
            .any(|s| s.status == SubagentStatus::Completed),
        "expected Completed SubagentUpdated: {sub_updates:?}"
    );
    assert!(!events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::SubagentRemoved { subagent_id, .. } if subagent_id == "tc-sub-1"
    )));
    let transcript = engine
        .subagent_transcript(&main.thread_id, "tc-sub-1")
        .await
        .expect("subagent_transcript")
        .expect("synthesized snapshot");
    assert!(transcript.has_rich_log);
    assert!(!transcript.entries.is_empty());

    // Background Claude subagent stays active after ToolCallUpdate completed
    engine
        .send_turn_for_thread(&main.thread_id, "CLAUDE_SUBAGENT_BACKGROUND")
        .await
        .expect("background subagent turn");
    tokio::time::sleep(Duration::from_millis(80)).await;
    let mut bg_events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        bg_events.push(ev);
    }
    assert!(bg_events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::SubagentUpdated { subagent, .. }
            if subagent.id == "tc-sub-bg"
                && subagent.status == SubagentStatus::Running
                && subagent.role == "bg-worker"
                && subagent.activity.as_deref() == Some("background active")
    )));
    assert!(!bg_events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::SubagentRemoved { subagent_id, .. } if subagent_id == "tc-sub-bg"
    )));

    // Following turn completion finalizes & retains background subagent
    engine
        .send_turn_for_thread(&main.thread_id, "PLAIN")
        .await
        .expect("follow-up turn");
    tokio::time::sleep(Duration::from_millis(80)).await;
    let mut cleanup_events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        cleanup_events.push(ev);
    }
    assert!(cleanup_events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::SubagentUpdated { subagent, .. }
            if subagent.id == "tc-sub-bg" && subagent.status == SubagentStatus::Completed
    )));
    assert!(!cleanup_events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::SubagentRemoved { subagent_id, .. } if subagent_id == "tc-sub-bg"
    )));
    let retained = engine.list_subagents().await.expect("list_subagents");
    let thread_subs = retained.get(&main.thread_id).expect("thread subagents");
    assert!(
        !thread_subs.iter().any(|s| s.id == "tc-sub-1"),
        "prior-turn completed subagent tc-sub-1 must be pruned when subsequent turn starts"
    );
    assert!(thread_subs
        .iter()
        .any(|s| s.id == "tc-sub-bg" && s.status == SubagentStatus::Completed));

    engine.shutdown().await;
}

#[tokio::test]
async fn test_send_turn_no_provider_group_only_workspace_reports_group_thread() {
    let engine = in_memory_engine().expect("in_memory");
    let _group = engine
        .create_group(Some("Only Group"), None)
        .await
        .expect("create_group");

    let err = engine
        .send_turn("hello")
        .await
        .expect_err("offline send_turn with only group must fail");
    match err {
        EngineError::InvalidParams(msg) => {
            assert!(
                msg.contains("group"),
                "expected error mentioning group thread, got: {msg}"
            );
            assert!(
                !msg.contains("terminal"),
                "must not misreport group thread as terminal, got: {msg}"
            );
        }
        other => panic!("expected InvalidParams, got: {other:?}"),
    }

    engine.shutdown().await;
}
