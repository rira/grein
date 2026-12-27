use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use grein_acp::{
    AcpInitializeResult, AcpPlanEntry, AcpSessionInfo, AcpSpawnConfig, AgentDriver,
    AgentDriverError, AgentDriverFactory, DriverEvent,
};
use grein_cli::bootstrap::adapter::{EngineClientPort, InitialSessionMode, LazyPrefsRepository};
use grein_cli::bootstrap::engine_deps_for_storage;
use grein_cli::engine::{
    AcpBackendConfig, AgentTurnPort, EngineClient, InProcessEngine, ThreadUseCasePort,
};
use grein_core::port::dto::{PlanEntry, PlanEntryStatus, TuiEngineEvent};
use grein_core::storage::sqlite::SqliteStorage;
use grein_tui::engine_port::TuiEnginePort;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio::time::timeout;

struct ChecklistDriver {
    running: AtomicBool,
    session_seq: AtomicU32,
    subscribers: Mutex<HashMap<String, mpsc::UnboundedSender<DriverEvent>>>,
}

impl ChecklistDriver {
    fn new() -> Self {
        Self {
            running: AtomicBool::new(true),
            session_seq: AtomicU32::new(1),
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
impl AgentDriver for ChecklistDriver {
    fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    async fn initialize(&self) -> Result<AcpInitializeResult, AgentDriverError> {
        Ok(AcpInitializeResult {
            protocol_version: 1,
            agent_name: Some("checklist-driver".into()),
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
        let seq = self.session_seq.fetch_add(1, Ordering::Relaxed);
        Ok(AcpSessionInfo {
            session_id: format!("checklist-sess-{seq}"),
            current_model_id: Some("checklist-model".into()),
            current_mode_id: Some("code".into()),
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
        if prompt == "CHECKLIST_AND_PARALLEL_TOOLS" {
            // 1. PlanUpdate 0/2
            self.emit(
                session_id,
                DriverEvent::PlanUpdate {
                    session_id: session_id.to_string(),
                    entries: vec![
                        AcpPlanEntry {
                            content: "Run test suite".into(),
                            status: "pending".into(),
                            priority: Some("high".into()),
                        },
                        AcpPlanEntry {
                            content: "Inspect Cargo.toml".into(),
                            status: "pending".into(),
                            priority: None,
                        },
                    ],
                },
            );

            // 2. Parallel ToolCall (tc-1 + tc-2)
            self.emit(
                session_id,
                DriverEvent::ToolCall {
                    session_id: session_id.to_string(),
                    tool_call_id: "tc-1".into(),
                    name: "run_command".into(),
                    title: "Run cargo test".into(),
                    args: json!({"command": "cargo test"}),
                    status: "pending".into(),
                    kind: None,
                    claude_tool_name: None,
                    raw_input: None,
                    parent_tool_use_id: None,
                },
            );
            self.emit(
                session_id,
                DriverEvent::ToolCall {
                    session_id: session_id.to_string(),
                    tool_call_id: "tc-2".into(),
                    name: "read_file".into(),
                    title: "Read Cargo.toml".into(),
                    args: json!({"path": "Cargo.toml"}),
                    status: "pending".into(),
                    kind: None,
                    claude_tool_name: None,
                    raw_input: None,
                    parent_tool_use_id: None,
                },
            );

            // PlanUpdate 1/2
            self.emit(
                session_id,
                DriverEvent::PlanUpdate {
                    session_id: session_id.to_string(),
                    entries: vec![
                        AcpPlanEntry {
                            content: "Run test suite".into(),
                            status: "in_progress".into(),
                            priority: Some("high".into()),
                        },
                        AcpPlanEntry {
                            content: "Inspect Cargo.toml".into(),
                            status: "running".into(),
                            priority: None,
                        },
                    ],
                },
            );

            // 3. Non-terminal ToolCallUpdate (in_progress with title & incremental output)
            self.emit(
                session_id,
                DriverEvent::ToolCallUpdate {
                    session_id: session_id.to_string(),
                    tool_call_id: "tc-1".into(),
                    name: String::new(),
                    title: Some("Running cargo test (3/10)".into()),
                    status: "in_progress".into(),
                    output: "test a ... ok\ntest b ... ok".into(),
                    kind: None,
                    claude_tool_name: None,
                    raw_input: None,
                    parent_tool_use_id: None,
                },
            );

            // 4. Terminal ToolCallUpdate for tc-1 while tc-2 is still active
            self.emit(
                session_id,
                DriverEvent::ToolCallUpdate {
                    session_id: session_id.to_string(),
                    tool_call_id: "tc-1".into(),
                    name: "run_command".into(),
                    title: None,
                    status: "completed".into(),
                    output: "10 passed".into(),
                    kind: None,
                    claude_tool_name: None,
                    raw_input: None,
                    parent_tool_use_id: None,
                },
            );

            // PlanUpdate 1/2 completed
            self.emit(
                session_id,
                DriverEvent::PlanUpdate {
                    session_id: session_id.to_string(),
                    entries: vec![
                        AcpPlanEntry {
                            content: "Run test suite".into(),
                            status: "completed".into(),
                            priority: Some("high".into()),
                        },
                        AcpPlanEntry {
                            content: "Inspect Cargo.toml".into(),
                            status: "in_progress".into(),
                            priority: None,
                        },
                    ],
                },
            );

            // Terminal ToolCallUpdate for tc-2 (last active tool)
            self.emit(
                session_id,
                DriverEvent::ToolCallUpdate {
                    session_id: session_id.to_string(),
                    tool_call_id: "tc-2".into(),
                    name: String::new(),
                    title: None,
                    status: "done".into(),
                    output: "[workspace]".into(),
                    kind: None,
                    claude_tool_name: None,
                    raw_input: None,
                    parent_tool_use_id: None,
                },
            );

            // PlanUpdate 2/2 completed
            self.emit(
                session_id,
                DriverEvent::PlanUpdate {
                    session_id: session_id.to_string(),
                    entries: vec![
                        AcpPlanEntry {
                            content: "Run test suite".into(),
                            status: "done".into(),
                            priority: Some("high".into()),
                        },
                        AcpPlanEntry {
                            content: "Inspect Cargo.toml".into(),
                            status: "completed".into(),
                            priority: None,
                        },
                    ],
                },
            );

            self.emit(
                session_id,
                DriverEvent::StreamChunk {
                    session_id: session_id.to_string(),
                    text: "Checklist complete".into(),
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
        } else {
            self.emit(
                session_id,
                DriverEvent::StreamChunk {
                    session_id: session_id.to_string(),
                    text: format!("Follow-up: {prompt}"),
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
        Ok(())
    }

    async fn shutdown(&self) -> Result<(), AgentDriverError> {
        self.running.store(false, Ordering::SeqCst);
        Ok(())
    }
}

struct ChecklistDriverFactory;

#[async_trait]
impl AgentDriverFactory for ChecklistDriverFactory {
    async fn spawn(
        &self,
        _config: &AcpSpawnConfig,
    ) -> Result<Arc<dyn AgentDriver>, AgentDriverError> {
        Ok(Arc::new(ChecklistDriver::new()))
    }
}

#[tokio::test]
async fn test_live_checklist_plan_updates_tool_progress_parallel_activity_and_hydration() {
    let temp = tempfile::tempdir().expect("tempdir");
    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory sqlite"));
    let acp_cfg = AcpBackendConfig {
        command: "checklist-stub".into(),
        args: Vec::new(),
        auth_method: None,
        cwd: temp.path().to_path_buf(),
    };
    let mut deps = engine_deps_for_storage(storage, temp.path().to_path_buf(), Some(acp_cfg));
    deps.agent_factory = Arc::new(ChecklistDriverFactory);

    let engine = Arc::new(InProcessEngine::with_dependencies(deps).expect("engine"));
    let main = engine.ensure_main_thread().await.expect("main thread");
    let mut rx = engine.subscribe_tui_events();

    engine
        .send_turn_for_thread(&main.thread_id, "CHECKLIST_AND_PARALLEL_TOOLS")
        .await
        .expect("turn 1");

    let mut events = Vec::new();
    while let Ok(Some(ev)) = timeout(Duration::from_millis(300), rx.recv()).await {
        let done = matches!(
            ev,
            TuiEngineEvent::ThreadStatusChanged { ref status, .. } if status == "idle"
        );
        events.push(ev);
        if done {
            break;
        }
    }

    // 1. PlanUpdated sequence (0/2 -> in_progress -> 1/2 -> 2/2)
    let plan_events: Vec<&Vec<PlanEntry>> = events
        .iter()
        .filter_map(|e| match e {
            TuiEngineEvent::PlanUpdated { thread_id, entries } if thread_id == &main.thread_id => {
                Some(entries)
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        plan_events.len(),
        4,
        "expected 4 PlanUpdated events: {plan_events:?}"
    );
    assert_eq!(
        plan_events[0].as_slice(),
        &[
            PlanEntry {
                content: "Run test suite".into(),
                status: PlanEntryStatus::Pending,
                priority: Some("high".into()),
            },
            PlanEntry {
                content: "Inspect Cargo.toml".into(),
                status: PlanEntryStatus::Pending,
                priority: None,
            },
        ]
    );
    assert_eq!(plan_events[2][0].status, PlanEntryStatus::Completed);
    assert_eq!(plan_events[2][1].status, PlanEntryStatus::InProgress);
    assert_eq!(plan_events[3][0].status, PlanEntryStatus::Completed);
    assert_eq!(plan_events[3][1].status, PlanEntryStatus::Completed);

    // 2. Parallel ToolInvoked timestamps
    let invoked_tc1 = events.iter().find_map(|e| match e {
        TuiEngineEvent::ToolInvoked {
            tool_call_id: Some(id),
            tool_name,
            started_at_ms,
            ..
        } if id == "tc-1" => Some((tool_name.clone(), *started_at_ms)),
        _ => None,
    });
    let invoked_tc2 = events.iter().find_map(|e| match e {
        TuiEngineEvent::ToolInvoked {
            tool_call_id: Some(id),
            tool_name,
            started_at_ms,
            ..
        } if id == "tc-2" => Some((tool_name.clone(), *started_at_ms)),
        _ => None,
    });
    assert_eq!(
        invoked_tc1.as_ref().map(|x| x.0.as_str()),
        Some("run_command")
    );
    assert!(
        invoked_tc1.and_then(|x| x.1).is_some(),
        "tc-1 started_at_ms must be set"
    );
    assert_eq!(
        invoked_tc2.as_ref().map(|x| x.0.as_str()),
        Some("read_file")
    );
    assert!(
        invoked_tc2.and_then(|x| x.1).is_some(),
        "tc-2 started_at_ms must be set"
    );

    // 3. Non-terminal ToolProgress
    let progress = events.iter().find_map(|e| match e {
        TuiEngineEvent::ToolProgress {
            thread_id,
            tool_call_id,
            tool_name,
            status,
            summary,
            output,
            updated_at_ms,
        } if thread_id == &main.thread_id => Some((
            tool_call_id.clone(),
            tool_name.clone(),
            status.clone(),
            summary.clone(),
            output.clone(),
            *updated_at_ms,
        )),
        _ => None,
    });
    assert_eq!(
        progress.as_ref().map(|p| (
            p.0.as_deref(),
            p.1.as_str(),
            p.2.as_deref(),
            p.3.as_deref(),
            p.4.as_deref(),
            p.5.is_some(),
        )),
        Some((
            Some("tc-1"),
            "run_command",
            Some("in_progress"),
            Some("Running cargo test (3/10)"),
            Some("test a ... ok\ntest b ... ok"),
            true,
        )),
        "expected ToolProgress with resolved tool_name from active_tool_names"
    );

    // 4. Terminal ToolResult timestamps + parallel ToolActivityUpdated transitions
    let result_tc1_pos = events
        .iter()
        .position(|e| {
            matches!(
                e,
                TuiEngineEvent::ToolResult {
                    tool_call_id: Some(id),
                    completed_at_ms: Some(_),
                    is_error: false,
                    ..
                } if id == "tc-1"
            )
        })
        .expect("tc-1 ToolResult with completed_at_ms");
    let result_tc2_pos = events
        .iter()
        .position(|e| {
            matches!(
                e,
                TuiEngineEvent::ToolResult {
                    tool_call_id: Some(id),
                    tool_name,
                    completed_at_ms: Some(_),
                    is_error: false,
                    ..
                } if id == "tc-2" && tool_name == "read_file"
            )
        })
        .expect("tc-2 ToolResult with completed_at_ms");

    let activity_after_tc1 = events[result_tc1_pos + 1..result_tc2_pos]
        .iter()
        .find_map(|e| match e {
            TuiEngineEvent::ToolActivityUpdated { tool_name, .. } => Some(tool_name.clone()),
            _ => None,
        })
        .expect("ToolActivityUpdated after tc-1 completion");
    assert_eq!(
        activity_after_tc1.as_deref(),
        Some("read_file"),
        "tc-1 finishing while tc-2 is active must keep tc-2 active instead of clearing to None"
    );

    let activity_after_tc2 = events[result_tc2_pos + 1..]
        .iter()
        .find_map(|e| match e {
            TuiEngineEvent::ToolActivityUpdated { tool_name, .. } => Some(tool_name.clone()),
            _ => None,
        })
        .expect("ToolActivityUpdated after tc-2 completion");
    assert_eq!(
        activity_after_tc2, None,
        "tc-2 finishing as last active tool must clear ToolActivityUpdated to None"
    );

    // 5. Hydration via agent_metadata() and EngineClientPort::hydrate_session()
    let metas = engine.agent_metadata().await.expect("agent_metadata");
    assert_eq!(metas.len(), 1);
    assert_eq!(metas[0].thread_id, main.thread_id);
    assert_eq!(metas[0].plan_entries, *plan_events[3]);

    let thread_metas = engine.thread_metadata().await.expect("thread_metadata");
    assert!(thread_metas.iter().any(|m| m.thread_id == main.thread_id));

    let client_port = EngineClientPort::new_with_mode_and_prefs(
        EngineClient::in_process(Arc::clone(&engine)),
        InitialSessionMode::Agent,
        Arc::new(LazyPrefsRepository::for_path(None)),
    );
    let _hydrated = client_port
        .hydrate_session()
        .await
        .expect("hydrate_session");
    let mut port_rx = client_port
        .subscribe_events()
        .await
        .expect("subscribe_events");
    let mut hydrated_events = Vec::new();
    while let Ok(ev) = port_rx.try_recv() {
        hydrated_events.push(ev);
    }
    assert!(
        hydrated_events.iter().any(|e| matches!(
            e,
            TuiEngineEvent::PlanUpdated { thread_id, entries }
                if thread_id == &main.thread_id && entries == plan_events[3]
        )),
        "hydrate_session must emit PlanUpdated from agent_metadata: {hydrated_events:?}"
    );

    // 6. New turn clears plan_entries on ActiveAcpSession
    engine
        .send_turn_for_thread(&main.thread_id, "plain-followup-turn")
        .await
        .expect("turn 2");
    let metas_after_turn2 = engine
        .agent_metadata()
        .await
        .expect("agent_metadata turn 2");
    assert!(
        metas_after_turn2[0].plan_entries.is_empty(),
        "starting a new turn must clear session.plan_entries, got: {:?}",
        metas_after_turn2[0].plan_entries
    );

    engine.shutdown().await;
}
