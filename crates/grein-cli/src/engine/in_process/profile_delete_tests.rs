use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use grein_acp::{
    AcpInitializeResult, AcpPermissionOption, AcpSessionCapabilities, AcpSessionInfo,
    AcpSpawnConfig, AgentDriver, AgentDriverError, AgentDriverFactory, DriverEvent,
};
use grein_core::model::{
    AnchorId, AuthorRole, ConversationNode, Thread, ThreadId, ThreadKind, ThreadStatus,
};
use grein_core::port::dto::{AgentSlashCommand, EngineStreamEvent};
use grein_core::storage::sqlite::SqliteStorage;
use serde_json::json;
use tokio::sync::{mpsc, Notify};
use tokio::time::timeout;

use super::super::super::ports::{AgentTurnPort, ThreadUseCasePort};
use super::super::super::types::{parse_typed_id, EngineError, RegisteredAgentProvider};
use super::super::{EngineDependencies, InProcessEngine};
use crate::skills_discovery::AgentCommandDiscoveryPort;
use crate::subagent_watch::NoopSubagentObserver;

struct CountingDiscovery {
    calls: AtomicUsize,
}

impl AgentCommandDiscoveryPort for CountingDiscovery {
    fn discover_commands(
        &self,
        _provider_hint: Option<&str>,
        _workspace_cwd: Option<&Path>,
    ) -> Vec<AgentSlashCommand> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        vec![AgentSlashCommand {
            name: "local-skill".to_string(),
            description: "[skill] Test skill".to_string(),
            arg_hint: None,
        }]
    }
}

struct DeleteStubDriver {
    running: AtomicBool,
    subscribers: Mutex<HashMap<String, Vec<mpsc::UnboundedSender<DriverEvent>>>>,
    next_session: AtomicUsize,
    prompt_entered: Arc<Notify>,
    perm_responses: Mutex<Vec<Option<String>>>,
    hang_with_permission: bool,
}

impl DeleteStubDriver {
    fn new(hang_with_permission: bool) -> Self {
        Self {
            running: AtomicBool::new(true),
            subscribers: Mutex::new(HashMap::new()),
            next_session: AtomicUsize::new(1),
            prompt_entered: Arc::new(Notify::new()),
            perm_responses: Mutex::new(Vec::new()),
            hang_with_permission,
        }
    }

    fn emit(&self, session_id: &str, ev: DriverEvent) {
        if let Some(list) = self.subscribers.lock().unwrap().get(session_id) {
            for tx in list {
                let _ = tx.send(ev.clone());
            }
        }
    }
}

#[async_trait]
impl AgentDriver for DeleteStubDriver {
    fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    async fn initialize(&self) -> Result<AcpInitializeResult, AgentDriverError> {
        Ok(AcpInitializeResult {
            protocol_version: 1,
            agent_name: Some("delete-stub".into()),
            agent_version: Some("1.0".into()),
            supports_system_prompt_append: true,
            supports_image_prompts: false,
            load_session: false,
            session_capabilities: AcpSessionCapabilities::default(),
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
        let seq = self.next_session.fetch_add(1, Ordering::SeqCst);
        Ok(AcpSessionInfo {
            session_id: format!("del-sess-{seq}"),
            ..AcpSessionInfo::default()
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
        _request_id: serde_json::Value,
        option_id: Option<&str>,
    ) -> Result<(), AgentDriverError> {
        self.perm_responses
            .lock()
            .unwrap()
            .push(option_id.map(str::to_string));
        Ok(())
    }

    async fn cancel_session(&self, _session_id: &str) -> Result<(), AgentDriverError> {
        Ok(())
    }

    async fn close_session(&self, session_id: &str) -> Result<(), AgentDriverError> {
        self.subscribers.lock().unwrap().remove(session_id);
        Ok(())
    }

    fn subscribe_session(&self, session_id: &str) -> mpsc::UnboundedReceiver<DriverEvent> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.subscribers
            .lock()
            .unwrap()
            .entry(session_id.to_string())
            .or_default()
            .push(tx);
        rx
    }

    async fn submit_prompt(&self, session_id: &str, _prompt: &str) -> Result<(), AgentDriverError> {
        self.prompt_entered.notify_waiters();
        if self.hang_with_permission {
            self.emit(
                session_id,
                DriverEvent::PermissionRequested {
                    session_id: session_id.to_string(),
                    request_id: json!("del-perm-1"),
                    tool_call_id: "tc-del-1".into(),
                    tool_name: "run_command".into(),
                    title: "Run".into(),
                    args: json!({"command": "sleep 60"}),
                    kind: None,
                    claude_tool_name: None,
                    options: vec![AcpPermissionOption {
                        option_id: "allow_once".into(),
                        name: "Allow".into(),
                        kind: "allow_once".into(),
                    }],
                },
            );
            std::future::pending::<()>().await;
            unreachable!();
        }
        self.emit(
            session_id,
            DriverEvent::StreamChunk {
                session_id: session_id.to_string(),
                text: "ok".into(),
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
        Ok(())
    }

    async fn shutdown(&self) -> Result<(), AgentDriverError> {
        self.running.store(false, Ordering::SeqCst);
        Ok(())
    }
}

struct DeleteStubFactory {
    driver: Arc<DeleteStubDriver>,
}

#[async_trait]
impl AgentDriverFactory for DeleteStubFactory {
    async fn spawn(&self, _cfg: &AcpSpawnConfig) -> Result<Arc<dyn AgentDriver>, AgentDriverError> {
        Ok(Arc::clone(&self.driver) as Arc<dyn AgentDriver>)
    }
}

fn build_engine_with_stub(
    temp_dir: &Path,
    driver: Arc<DeleteStubDriver>,
    discovery: Option<Arc<dyn AgentCommandDiscoveryPort>>,
) -> Arc<InProcessEngine> {
    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory"));
    let provider = RegisteredAgentProvider {
        id: "del-stub".into(),
        plugin_id: "agent.del-stub".into(),
        display_name: "DelStub".into(),
        kind: "acp".into(),
        available: true,
        executable: Some("/bin/del-stub".into()),
        args: Vec::new(),
        auth_method: None,
        install_hint: None,
        driver_factory: Arc::new(DeleteStubFactory { driver }),
        subagent_observer: Arc::new(NoopSubagentObserver::new()),
        quota_provider: None,
    };
    let mut deps = EngineDependencies::for_storage(storage, temp_dir.to_path_buf(), None);
    deps.providers = vec![provider];
    deps.command_discovery = discovery;
    Arc::new(InProcessEngine::with_dependencies(deps).expect("engine"))
}

#[tokio::test]
async fn delete_nested_group_cascades_all_descendants_and_preserves_siblings() {
    let engine = InProcessEngine::in_memory().expect("in_memory");
    let main = engine.ensure_main_thread().await.expect("main");
    let main_tid = parse_typed_id::<ThreadId>(&main.thread_id).expect("main_tid");
    let root_group_id = engine
        .runtime
        .storage
        .get_thread(&main_tid)
        .unwrap()
        .unwrap()
        .parent_thread_id
        .expect("root group")
        .0
        .to_string();

    let nested = engine
        .create_group(Some("Nested"), Some(&root_group_id))
        .await
        .expect("nested group");
    let child = engine
        .create_agent_thread(Some("Child"), None, Some(&nested.thread_id), None)
        .await
        .expect("child agent");
    let grandchild = engine
        .create_group(Some("Deep"), Some(&nested.thread_id))
        .await
        .expect("deep group");
    let deep_child = engine
        .create_agent_thread(Some("DeepChild"), None, Some(&grandchild.thread_id), None)
        .await
        .expect("deep child");

    let next_active = engine
        .delete_thread(&nested.thread_id)
        .await
        .expect("cascade delete nested group");
    assert_eq!(next_active, main.thread_id);

    let remaining_ids: Vec<String> = engine
        .list_threads()
        .await
        .expect("list_threads")
        .into_iter()
        .map(|t| t.thread_id)
        .collect();
    assert!(remaining_ids.contains(&root_group_id));
    assert!(remaining_ids.contains(&main.thread_id));
    assert!(!remaining_ids.contains(&nested.thread_id));
    assert!(!remaining_ids.contains(&child.thread_id));
    assert!(!remaining_ids.contains(&grandchild.thread_id));
    assert!(!remaining_ids.contains(&deep_child.thread_id));
}

#[tokio::test]
async fn delete_sole_root_group_auto_seeds_fresh_thread_without_leaking_history() {
    let engine = InProcessEngine::in_memory().expect("in_memory");
    let main = engine.ensure_main_thread().await.expect("main");
    let main_tid = parse_typed_id::<ThreadId>(&main.thread_id).expect("main_tid");
    let main_row = engine
        .runtime
        .storage
        .get_thread(&main_tid)
        .unwrap()
        .unwrap();
    let root_group_id = main_row.parent_thread_id.expect("root group").0.to_string();

    let old_node = ConversationNode::new(
        grein_core::model::NodeId::new(),
        Some(main_row.active_leaf_id),
        AuthorRole::User,
        "deleted secret history".to_string(),
    );
    engine.runtime.storage.insert_node(&old_node).unwrap();
    engine
        .runtime
        .storage
        .update_thread_leaf(&main_tid, &old_node.id)
        .unwrap();

    let sole_err = engine
        .delete_thread(&main.thread_id)
        .await
        .expect_err("deleting sole non-group agent thread must still fail");
    assert!(matches!(
        sole_err,
        EngineError::InvalidParams(ref msg) if msg == "cannot delete the only thread"
    ));

    let mut rx = engine.subscribe_tui_events();
    let next_active = engine
        .delete_thread(&root_group_id)
        .await
        .expect("deleting sole root group must auto-seed fresh root and thread");
    assert_ne!(next_active, main.thread_id);
    assert_ne!(next_active, root_group_id);
    assert!(!next_active.is_empty());

    let threads = engine.runtime.storage.list_threads().expect("list_threads");
    let new_tid = parse_typed_id::<ThreadId>(&next_active).expect("new_tid");
    let new_thread = threads
        .iter()
        .find(|t| t.id == new_tid)
        .expect("seeded starter thread present");
    assert_eq!(new_thread.kind, ThreadKind::Agent);
    assert!(new_thread.parent_thread_id.is_some());
    assert!(!threads.iter().any(|t| t.id == main_tid));

    let transcript = engine
        .get_thread_transcript(&next_active)
        .await
        .expect("fresh transcript");
    assert!(
        transcript.is_empty(),
        "auto-seeded starter thread must not inherit deleted conversation history: {transcript:?}"
    );

    let mut events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        events.push(ev);
    }
    let created_idx = events
        .iter()
        .position(|e| matches!(e, EngineStreamEvent::ThreadCreated { thread } if thread.id == next_active))
        .expect("ThreadCreated emitted for seeded starter thread");
    let deleted_idx = events
        .iter()
        .position(|e| matches!(e, EngineStreamEvent::ThreadDeleted { thread_id, .. } if thread_id == &root_group_id))
        .expect("ThreadDeleted emitted for deleted root group");
    assert!(
        created_idx < deleted_idx,
        "ThreadCreated for auto-seeded thread should precede ThreadDeleted"
    );
}

#[tokio::test]
async fn delete_group_with_dangling_parent_cascades_as_profile_root() {
    let engine = InProcessEngine::in_memory().expect("in_memory");
    let main = engine.ensure_main_thread().await.expect("main");
    let root_node = ConversationNode::new_root(AuthorRole::System, "");
    engine.runtime.storage.insert_node(&root_node).unwrap();

    let orphan_group_id = ThreadId::new_v7();
    let mut orphan_group = Thread::new(
        orphan_group_id,
        root_node.id,
        AnchorId::new(),
        root_node.id,
        ThreadStatus::Idle,
    )
    .with_kind(ThreadKind::Group)
    .with_title("OrphanRoot".to_string());
    orphan_group.parent_thread_id = Some(ThreadId::new_v7());
    engine.runtime.storage.insert_thread(&orphan_group).unwrap();

    let child = engine
        .create_agent_thread(
            Some("OrphanChild"),
            None,
            Some(&orphan_group_id.0.to_string()),
            None,
        )
        .await
        .expect("orphan child");

    let next = engine
        .delete_thread(&orphan_group_id.0.to_string())
        .await
        .expect("delete dangling-parent group");
    assert_eq!(next, main.thread_id);

    let ids: Vec<String> = engine
        .list_threads()
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.thread_id)
        .collect();
    assert!(!ids.contains(&orphan_group_id.0.to_string()));
    assert!(!ids.contains(&child.thread_id));
}

#[tokio::test]
async fn delete_group_pre_cancels_active_queued_and_permission_child_without_hanging() {
    let temp = tempfile::tempdir().expect("tempdir");
    let driver = Arc::new(DeleteStubDriver::new(true));
    let engine = build_engine_with_stub(temp.path(), Arc::clone(&driver), None);
    engine.set_test_cancel_grace_timeout(Duration::from_millis(60));

    let _main = engine.ensure_main_thread().await.expect("main");
    let doomed_group = engine
        .create_group(Some("Doomed"), None)
        .await
        .expect("group");
    let doomed_child = engine
        .create_agent_thread(Some("BusyChild"), None, Some(&doomed_group.thread_id), None)
        .await
        .expect("child");
    let mut rx = engine.subscribe_tui_events();

    let eng_turn = Arc::clone(&engine);
    let child_id = doomed_child.thread_id.clone();
    let turn_task = tokio::spawn(async move {
        eng_turn
            .send_turn_for_thread(&child_id, "block on perm")
            .await
    });

    let perm_req_id = timeout(Duration::from_secs(2), async {
        loop {
            if let Some(EngineStreamEvent::PermissionRequested {
                request_id,
                thread_id,
                ..
            }) = rx.recv().await
            {
                if thread_id.as_deref() == Some(doomed_child.thread_id.as_str()) {
                    break request_id;
                }
            }
        }
    })
    .await
    .expect("PermissionRequested");

    engine
        .enqueue_thread_turn(&doomed_child.thread_id, "queued followup", &[])
        .await
        .expect("enqueue followup");

    timeout(
        Duration::from_secs(3),
        engine.delete_thread(&doomed_group.thread_id),
    )
    .await
    .expect("delete_thread must not hang on busy/permission/queued child")
    .expect("delete_thread ok");

    let _ = timeout(Duration::from_secs(2), turn_task).await;
    let mut saw_cleared = false;
    let mut saw_perm_cancelled = false;
    let expected_span_id = format!("perm:{perm_req_id}");
    while let Ok(ev) = rx.try_recv() {
        match ev {
            EngineStreamEvent::PermissionsCleared { ref thread_id }
                if thread_id == &doomed_child.thread_id =>
            {
                saw_cleared = true;
            }
            EngineStreamEvent::ExecutionSpanUpdated {
                ref thread_id,
                ref span,
            } if thread_id == &doomed_child.thread_id
                && span.span_id == expected_span_id
                && span.phase == grein_core::port::dto::SpanPhase::Cancelled =>
            {
                saw_perm_cancelled = true;
            }
            _ => {}
        }
    }
    assert!(
        saw_cleared,
        "delete pre-cancel must emit PermissionsCleared for doomed child"
    );
    assert!(
        saw_perm_cancelled,
        "delete pre-cancel must cancel perm:* span for doomed child"
    );
    assert_eq!(
        *driver.perm_responses.lock().unwrap(),
        vec![None],
        "pre-cancel must respond None to pending permission before acquiring delete locks"
    );
    assert!(engine
        .runtime
        .lock()
        .unwrap()
        .pending_permissions
        .is_empty());

    let ids: Vec<String> = engine
        .list_threads()
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.thread_id)
        .collect();
    assert!(!ids.contains(&doomed_group.thread_id));
    assert!(!ids.contains(&doomed_child.thread_id));

    engine.shutdown().await;
}

#[tokio::test]
async fn agent_options_runs_skill_discovery_once_on_cold_start_and_zero_on_warm_session() {
    let temp = tempfile::tempdir().expect("tempdir");
    let driver = Arc::new(DeleteStubDriver::new(false));
    let discovery = Arc::new(CountingDiscovery {
        calls: AtomicUsize::new(0),
    });
    let engine = build_engine_with_stub(
        temp.path(),
        Arc::clone(&driver),
        Some(Arc::clone(&discovery) as Arc<dyn AgentCommandDiscoveryPort>),
    );
    let main = engine.ensure_main_thread().await.expect("main");

    let cold = engine
        .agent_options(&main.thread_id)
        .await
        .expect("cold agent_options");
    assert_eq!(discovery.calls.load(Ordering::SeqCst), 1);
    assert!(cold
        .available_commands
        .iter()
        .any(|c| c.name == "local-skill"));

    let warm = engine
        .agent_options(&main.thread_id)
        .await
        .expect("warm agent_options");
    assert_eq!(discovery.calls.load(Ordering::SeqCst), 1);
    assert!(warm
        .available_commands
        .iter()
        .any(|c| c.name == "local-skill"));

    engine.shutdown().await;
}

#[tokio::test]
async fn delete_sole_non_group_thread_preserves_queue_and_permission() {
    let temp = tempfile::tempdir().expect("tempdir");
    let driver = Arc::new(DeleteStubDriver::new(true));
    let engine = build_engine_with_stub(temp.path(), Arc::clone(&driver), None);
    let main = engine.ensure_main_thread().await.expect("main");
    let mut rx = engine.subscribe_tui_events();
    let (eng_turn, tid) = (Arc::clone(&engine), main.thread_id.clone());
    let turn = tokio::spawn(async move { eng_turn.send_turn_for_thread(&tid, "wait").await });
    timeout(Duration::from_secs(2), async {
        while !matches!(
            rx.recv().await,
            Some(EngineStreamEvent::PermissionRequested { .. })
        ) {}
    })
    .await
    .expect("PermissionRequested");
    engine
        .enqueue_thread_turn(&main.thread_id, "keep me", &[])
        .await
        .expect("enqueue");
    let err = engine
        .delete_thread(&main.thread_id)
        .await
        .expect_err("sole delete rejected");
    assert!(
        matches!(err, EngineError::InvalidParams(ref m) if m == "cannot delete the only thread")
    );
    assert!(driver.perm_responses.lock().unwrap().is_empty());
    assert_eq!(engine.runtime.lock().unwrap().pending_permissions.len(), 1);
    assert!(engine
        .runtime
        .turn_queues
        .snapshot_all()
        .iter()
        .any(|q| q.thread_id == main.thread_id && q.queued_turns.len() == 1));
    turn.abort();
    engine.shutdown().await;
}
