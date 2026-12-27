use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use grein_acp::{
    AcpInitializeResult, AcpSessionInfo, AcpSpawnConfig, AgentDriver, AgentDriverError,
    AgentDriverFactory, DriverEvent,
};
use grein_cli::bootstrap::engine_deps_for_storage;
use grein_cli::bootstrap::plugins::{ClaudeAgentPlugin, CustomAcpAgentPlugin};
use grein_cli::bootstrap::registry::AgentPlugin;
use grein_cli::discovery::{AcpAgent, AcpAgentKind};
use grein_cli::engine::{AgentTurnPort, InProcessEngine, ThreadUseCasePort};
use grein_core::port::dto::{SubagentTranscriptEntryKind, TuiEngineEvent};
use grein_core::storage::sqlite::SqliteStorage;
use serde_json::{json, Value};
use tokio::sync::mpsc;

struct StubStreamDriver {
    subscribers: Mutex<HashMap<String, mpsc::UnboundedSender<DriverEvent>>>,
    mode: &'static str,
}

impl StubStreamDriver {
    fn new(mode: &'static str) -> Self {
        Self {
            subscribers: Mutex::new(HashMap::new()),
            mode,
        }
    }

    fn emit(&self, session_id: &str, ev: DriverEvent) {
        if let Some(tx) = self.subscribers.lock().unwrap().get(session_id) {
            let _ = tx.send(ev);
        }
    }
}

#[async_trait]
impl AgentDriver for StubStreamDriver {
    fn is_running(&self) -> bool {
        true
    }

    async fn initialize(&self) -> Result<AcpInitializeResult, AgentDriverError> {
        Ok(AcpInitializeResult::default())
    }

    async fn authenticate(&self, _method: &str) -> Result<(), AgentDriverError> {
        Ok(())
    }

    async fn new_session(
        &self,
        _cwd: &std::path::Path,
        _append: Option<&str>,
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        Ok(AcpSessionInfo {
            session_id: "sess-claude-stream".to_string(),
            ..Default::default()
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
        _id: Value,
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

    async fn submit_prompt(
        &self,
        session_id: &str,
        _content: &str,
    ) -> Result<(), AgentDriverError> {
        match self.mode {
            "layer1_only" => {
                self.emit(
                    session_id,
                    DriverEvent::ToolCall {
                        session_id: session_id.into(),
                        tool_call_id: "tc-task-1".into(),
                        name: "Task".into(),
                        title: "Task".into(),
                        args: json!({"prompt": "Check Cargo.toml dependencies", "subagent_type": "Explore"}),
                        status: "pending".into(),
                        kind: Some("think".into()),
                        claude_tool_name: Some("Task".into()),
                        raw_input: None,
                        parent_tool_use_id: None,
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::ThoughtChunk {
                        session_id: session_id.into(),
                        text: "Checking child chunk...".into(),
                        parent_tool_use_id: Some("tc-task-1".into()),
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::StreamChunk {
                        session_id: session_id.into(),
                        text: "Child streamed ".into(),
                        parent_tool_use_id: Some("tc-task-1".into()),
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::StreamChunk {
                        session_id: session_id.into(),
                        text: "body line.".into(),
                        parent_tool_use_id: Some("tc-task-1".into()),
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::StreamChunk {
                        session_id: session_id.into(),
                        text: "Parent summary.".into(),
                        parent_tool_use_id: None,
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::ToolCall {
                        session_id: session_id.into(),
                        tool_call_id: "tc-child-read".into(),
                        name: "Read".into(),
                        title: "Read Cargo.toml".into(),
                        args: json!({"file_path": "Cargo.toml"}),
                        status: "pending".into(),
                        kind: Some("read".into()),
                        claude_tool_name: Some("Read".into()),
                        raw_input: None,
                        parent_tool_use_id: Some("tc-task-1".into()),
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::ToolCallUpdate {
                        session_id: session_id.into(),
                        tool_call_id: "tc-child-read".into(),
                        name: "Read".into(),
                        title: None,
                        status: "failed".into(),
                        output: "permission denied".into(),
                        kind: None,
                        claude_tool_name: Some("Read".into()),
                        raw_input: None,
                        parent_tool_use_id: Some("tc-task-1".into()),
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::ToolCallUpdate {
                        session_id: session_id.into(),
                        tool_call_id: "tc-task-1".into(),
                        name: "Task".into(),
                        title: None,
                        status: "completed".into(),
                        output: "Finished inspection".into(),
                        kind: None,
                        claude_tool_name: Some("Task".into()),
                        raw_input: None,
                        parent_tool_use_id: None,
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::PromptCompleted {
                        session_id: session_id.into(),
                        stop_reason: "end_turn".into(),
                        usage: None,
                    },
                );
            }
            "with_layer2_file" => {
                self.emit(
                    session_id,
                    DriverEvent::ToolCall {
                        session_id: session_id.into(),
                        tool_call_id: "tc-agent-l2".into(),
                        name: "Agent".into(),
                        title: "Agent".into(),
                        args: json!({"prompt": "Audit subagent streaming", "description": "Audit", "subagent_type": "Explore"}),
                        status: "pending".into(),
                        kind: Some("think".into()),
                        claude_tool_name: Some("Agent".into()),
                        raw_input: None,
                        parent_tool_use_id: None,
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::ToolCallUpdate {
                        session_id: session_id.into(),
                        tool_call_id: "tc-agent-l2".into(),
                        name: "Agent".into(),
                        title: None,
                        status: "completed".into(),
                        output: "agentId: c9988".into(),
                        kind: None,
                        claude_tool_name: Some("Agent".into()),
                        raw_input: None,
                        parent_tool_use_id: None,
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::PromptCompleted {
                        session_id: session_id.into(),
                        stop_reason: "end_turn".into(),
                        usage: None,
                    },
                );
            }
            _ => {}
        }
        Ok(())
    }

    async fn shutdown(&self) -> Result<(), AgentDriverError> {
        Ok(())
    }
}

struct StubFactory(Arc<StubStreamDriver>);

#[async_trait]
impl AgentDriverFactory for StubFactory {
    async fn spawn(
        &self,
        _config: &AcpSpawnConfig,
    ) -> Result<Arc<dyn AgentDriver>, AgentDriverError> {
        Ok(Arc::clone(&self.0) as Arc<dyn AgentDriver>)
    }
}

#[tokio::test]
async fn claude_task_streams_layer1_transcript_events_and_serves_rich_snapshot() {
    let temp = tempfile::tempdir().expect("tempdir");
    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory"));
    let driver = Arc::new(StubStreamDriver::new("layer1_only"));
    let plugin = ClaudeAgentPlugin::with_projects_root(
        Some(PathBuf::from("/usr/bin/claude-agent-acp")),
        temp.path().join("missing-projects"),
        None,
    );
    let observer = plugin.subagent_observer();
    assert!(observer.accepts_claude_subagents());

    let mut deps = engine_deps_for_storage(
        storage,
        temp.path().to_path_buf(),
        plugin.acp_backend_config(temp.path()),
    );
    deps.agent_factory = Arc::new(StubFactory(Arc::clone(&driver)));
    deps.subagent_observer = observer;

    let engine = InProcessEngine::with_dependencies(deps).expect("engine");
    let main = engine.ensure_main_thread().await.expect("main");
    let mut rx = engine.subscribe_tui_events();

    engine
        .send_turn_for_thread(&main.thread_id, "run task")
        .await
        .expect("send turn");
    tokio::time::sleep(Duration::from_millis(60)).await;

    let mut all_events = Vec::new();
    let mut stream_events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if let TuiEngineEvent::SubagentTranscriptUpdated {
            subagent_id,
            seq,
            entries,
            has_rich_log,
            ..
        } = &ev
        {
            if subagent_id == "tc-task-1" {
                stream_events.push((*seq, entries.clone(), *has_rich_log));
            }
        }
        all_events.push(ev);
    }
    assert!(
        stream_events.len() >= 3,
        "expected streamed layer1 transcript events: {stream_events:?}"
    );
    assert!(stream_events.iter().all(|(_, _, rich)| *rich));
    for w in stream_events.windows(2) {
        assert!(w[1].0 > w[0].0, "seqs must strictly increase");
    }

    let snap = engine
        .subagent_transcript(&main.thread_id, "tc-task-1")
        .await
        .expect("subagent_transcript")
        .expect("snapshot");
    assert!(snap.has_rich_log);
    assert_eq!(snap.entries[0].title, "Prompt");
    assert!(snap
        .entries
        .iter()
        .any(|e| e.kind == SubagentTranscriptEntryKind::Thought
            && e.detail.as_deref() == Some("Checking child chunk...")));
    assert!(snap
        .entries
        .iter()
        .any(|e| e.kind == SubagentTranscriptEntryKind::Message
            && e.detail.as_deref() == Some("Child streamed body line.")));
    assert!(snap
        .entries
        .iter()
        .any(|e| e.kind == SubagentTranscriptEntryKind::Error && e.title == "Read failed"));
    assert!(snap
        .entries
        .iter()
        .any(|e| e.kind == SubagentTranscriptEntryKind::Message && e.title == "Result"));

    let mut parent_chunks = String::new();
    let mut parent_thoughts = String::new();
    for ev in &all_events {
        match ev {
            TuiEngineEvent::StreamChunk { content, .. } => parent_chunks.push_str(content),
            TuiEngineEvent::ThoughtChunk { content, .. } => parent_thoughts.push_str(content),
            _ => {}
        }
    }
    assert!(
        !parent_chunks.contains("Child streamed"),
        "child stream must not leak to parent: {parent_chunks:?}"
    );
    assert!(
        !parent_thoughts.contains("Checking child chunk"),
        "child thought must not leak to parent: {parent_thoughts:?}"
    );
    assert!(
        parent_chunks.contains("Parent summary."),
        "parent chunk must still route: {parent_chunks:?}"
    );

    engine.shutdown().await;
}

#[tokio::test]
async fn claude_agent_plugin_wires_claude_observer_for_layer2_jsonl_transcript() {
    let temp = tempfile::tempdir().expect("tempdir");
    let projects_root = temp.path().join("claude-projects");
    let cwd = temp.path().join("repo");
    fs::create_dir_all(&cwd).unwrap();
    let encoded: String = cwd
        .to_string_lossy()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let agent_jsonl = projects_root
        .join(encoded)
        .join("sess-claude-stream")
        .join("subagents")
        .join("agent-c9988.jsonl");
    fs::create_dir_all(agent_jsonl.parent().unwrap()).unwrap();
    fs::write(
        &agent_jsonl,
        format!(
            "{}\n{}\n",
            json!({
                "type": "user",
                "sessionId": "sess-claude-stream",
                "message": {"role": "user", "content": "Audit subagent streaming"}
            }),
            json!({
                "type": "assistant",
                "sessionId": "sess-claude-stream",
                "message": {
                    "role": "assistant",
                    "model": "claude-sonnet-4-5",
                    "content": [
                        {"type": "thinking", "thinking": "Reading events.rs"},
                        {"type": "text", "text": "Streaming contract verified."}
                    ]
                }
            })
        ),
    )
    .unwrap();

    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory"));
    let driver = Arc::new(StubStreamDriver::new("with_layer2_file"));
    let plugin = ClaudeAgentPlugin::with_projects_root(
        Some(PathBuf::from("/usr/bin/claude-agent-acp")),
        projects_root,
        None,
    );

    let mut deps = engine_deps_for_storage(storage, cwd.clone(), plugin.acp_backend_config(&cwd));
    deps.agent_factory = Arc::new(StubFactory(Arc::clone(&driver)));
    deps.subagent_observer = plugin.subagent_observer();

    let engine = InProcessEngine::with_dependencies(deps).expect("engine");
    let main = engine.ensure_main_thread().await.expect("main");

    engine
        .send_turn_for_thread(&main.thread_id, "run agent")
        .await
        .expect("send turn");
    tokio::time::sleep(Duration::from_millis(60)).await;

    let snap = engine
        .subagent_transcript(&main.thread_id, "tc-agent-l2")
        .await
        .expect("subagent_transcript")
        .expect("layer2 snapshot");
    assert!(snap.has_rich_log);
    assert_eq!(snap.model.as_deref(), Some("claude-sonnet-4-5"));
    assert_eq!(
        snap.entries.iter().filter(|e| e.title == "Prompt").count(),
        1,
        "Prompt must not be duplicated between Layer 1 and Layer 2"
    );
    assert!(snap
        .entries
        .iter()
        .any(|e| e.kind == SubagentTranscriptEntryKind::Thought
            && e.detail.as_deref() == Some("Reading events.rs")));
    assert!(snap
        .entries
        .iter()
        .any(|e| e.kind == SubagentTranscriptEntryKind::Message
            && e.detail.as_deref() == Some("Streaming contract verified.")));

    engine.shutdown().await;
}

#[test]
fn custom_acp_plugin_from_discovered_attaches_kind_appropriate_observer() {
    let custom_claude = CustomAcpAgentPlugin::from_discovered(
        0,
        AcpAgent {
            kind: AcpAgentKind::Claude,
            executable_path: PathBuf::from("/usr/local/bin/claude-agent-acp"),
            args: Vec::new(),
        },
    );
    assert!(
        custom_claude.subagent_observer().accepts_claude_subagents(),
        "CustomAcpAgentPlugin for Claude kind must attach ClaudeSubagentObserver"
    );

    let custom_custom = CustomAcpAgentPlugin::from_discovered(
        1,
        AcpAgent {
            kind: AcpAgentKind::Custom,
            executable_path: PathBuf::from("/usr/local/bin/my-acp"),
            args: Vec::new(),
        },
    );
    assert!(!custom_custom.subagent_observer().accepts_claude_subagents());
}
