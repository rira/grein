use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use grein_core::port::dto::{ImageAttachment, TuiEngineEvent};
use grein_tui::engine_port::TuiEnginePort;
use tokio::time::timeout;

use super::super::{AgentSessionPort, AgentTurnPort, InProcessEngine, ThreadUseCasePort};
use super::turn_queue::{acp_cfg, wait_for_event};
use super::write_executable_script;
use crate::bootstrap::adapter::{EngineClientPort, InitialSessionMode};

#[cfg(unix)]
#[tokio::test]
async fn resume_existing_thread_broadcasts_thread_transcript_updated() {
    let temp = tempfile::tempdir().expect("tempdir");
    let db_path = temp.path().join("session.db");
    let script = write_executable_script(
        temp.path(),
        "mock_acp_replay.sh",
        r#"#!/bin/sh
while IFS= read -r line; do
    rest=${line#*\"id\":}; id=${rest%%,*}; id=${id%%\}*}
    case "$line" in
        *'"method":"initialize"'*)
            printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentInfo":{"name":"mock","version":"1.0"},"authMethods":[],"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"list":{},"load":true}}}}\n' "$id"
            ;;
        *'"method":"session/load"'*)
            printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"hist-9","update":{"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"Replayed Q"}}}}\n'
            printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"hist-9","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Replayed A"}}}}\n'
            printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id"
            ;;
    esac
done
"#,
    );

    let engine = InProcessEngine::open_with_config(
        &db_path,
        temp.path().to_path_buf(),
        Some(acp_cfg(temp.path(), &script)),
    )
    .expect("open");
    let main = engine.ensure_main_thread().await.expect("main");
    let mut rx = engine.subscribe_tui_events();

    let summary = engine
        .resume_agent_session(&main.thread_id, "hist-9", None, None)
        .await
        .expect("resume");
    assert_eq!(summary.thread_id, main.thread_id);

    let ev = wait_for_event(&mut rx, |e| {
        matches!(
            e,
            TuiEngineEvent::ThreadTranscriptUpdated { thread_id, .. }
                if thread_id == &main.thread_id
        )
    })
    .await;
    match ev {
        TuiEngineEvent::ThreadTranscriptUpdated { turns, .. } => {
            assert_eq!(turns.len(), 2);
            assert_eq!(turns[0].role, "user");
            assert_eq!(turns[0].content, "Replayed Q");
            assert_eq!(turns[1].role, "assistant");
            assert_eq!(turns[1].content, "Replayed A");
        }
        other => unreachable!("{other:?}"),
    }

    engine.shutdown().await;
}

#[derive(Default)]
struct GateDriverState {
    prompts: Vec<String>,
    cancelled_at_prompt_count: Vec<usize>,
    hold_prompt: Option<tokio::sync::watch::Receiver<bool>>,
    cancel_entered: Option<tokio::sync::watch::Sender<bool>>,
    cancel_release: Option<tokio::sync::watch::Receiver<bool>>,
    cancel_fail: bool,
    fail_on_substring: Option<String>,
}

struct GateDriver {
    seq: std::sync::atomic::AtomicU32,
    subs: std::sync::Mutex<
        std::collections::HashMap<
            String,
            tokio::sync::mpsc::UnboundedSender<grein_acp::DriverEvent>,
        >,
    >,
    state: Arc<std::sync::Mutex<GateDriverState>>,
}

impl GateDriver {
    fn new(state: Arc<std::sync::Mutex<GateDriverState>>) -> Self {
        Self {
            seq: std::sync::atomic::AtomicU32::new(1),
            subs: Default::default(),
            state,
        }
    }
    fn emit(&self, sid: &str, ev: grein_acp::DriverEvent) {
        if let Some(tx) = self.subs.lock().unwrap().get(sid) {
            let _ = tx.send(ev);
        }
    }
}

#[async_trait::async_trait]
impl grein_acp::AgentDriver for GateDriver {
    fn is_running(&self) -> bool {
        true
    }
    async fn initialize(
        &self,
    ) -> Result<grein_acp::AcpInitializeResult, grein_acp::AgentDriverError> {
        Ok(grein_acp::AcpInitializeResult {
            protocol_version: 1,
            agent_name: Some("gate".into()),
            agent_version: Some("1.0".into()),
            supports_system_prompt_append: true,
            supports_image_prompts: true,
            load_session: true,
            session_capabilities: grein_acp::AcpSessionCapabilities {
                list: true,
                load: true,
                resume: true,
                fork: false,
            },
            mcp_capabilities: None,
            auth_method_ids: Vec::new(),
        })
    }
    async fn authenticate(&self, _: &str) -> Result<(), grein_acp::AgentDriverError> {
        Ok(())
    }
    async fn new_session(
        &self,
        _: &Path,
        _: Option<&str>,
    ) -> Result<grein_acp::AcpSessionInfo, grein_acp::AgentDriverError> {
        let n = self.seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(grein_acp::AcpSessionInfo {
            session_id: format!("gate-sess-{n}"),
            ..Default::default()
        })
    }
    async fn load_session(
        &self,
        session_id: &str,
        _: &Path,
        _: &[grein_acp::AcpMcpServer],
    ) -> Result<grein_acp::AcpSessionInfo, grein_acp::AgentDriverError> {
        Ok(grein_acp::AcpSessionInfo {
            session_id: session_id.to_string(),
            ..Default::default()
        })
    }
    async fn send_prompt(
        &self,
        sid: &str,
        _: &str,
    ) -> Result<
        tokio::sync::mpsc::UnboundedReceiver<grein_acp::DriverEvent>,
        grein_acp::AgentDriverError,
    > {
        Ok(self.subscribe_session(sid))
    }
    async fn respond_permission(
        &self,
        _: serde_json::Value,
        _: Option<&str>,
    ) -> Result<(), grein_acp::AgentDriverError> {
        Ok(())
    }
    async fn cancel_session(&self, _: &str) -> Result<(), grein_acp::AgentDriverError> {
        let (entered, release, fail) = {
            let mut g = self.state.lock().unwrap();
            let count = g.prompts.len();
            g.cancelled_at_prompt_count.push(count);
            (
                g.cancel_entered.clone(),
                g.cancel_release.clone(),
                g.cancel_fail,
            )
        };
        if let Some(n) = entered {
            let _ = n.send(true);
        }
        if let Some(mut r) = release {
            let _ = r.wait_for(|v| *v).await;
        }
        if fail {
            return Err(grein_acp::AgentDriverError::Transport(
                "cancel failed".into(),
            ));
        }
        Ok(())
    }
    async fn close_session(&self, _: &str) -> Result<(), grein_acp::AgentDriverError> {
        Ok(())
    }
    fn subscribe_session(
        &self,
        sid: &str,
    ) -> tokio::sync::mpsc::UnboundedReceiver<grein_acp::DriverEvent> {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        self.subs.lock().unwrap().insert(sid.to_string(), tx);
        rx
    }
    async fn submit_prompt(
        &self,
        sid: &str,
        prompt: &str,
    ) -> Result<(), grein_acp::AgentDriverError> {
        let (hold, fail) = {
            let mut g = self.state.lock().unwrap();
            g.prompts.push(prompt.to_string());
            let hold = if prompt.contains("HOLD") {
                g.hold_prompt.clone()
            } else {
                None
            };
            let fail = g
                .fail_on_substring
                .as_deref()
                .is_some_and(|s| prompt.contains(s));
            (hold, fail)
        };
        if fail {
            return Err(grein_acp::AgentDriverError::Transport(
                "mock prompt failed".into(),
            ));
        }
        self.emit(
            sid,
            grein_acp::DriverEvent::StreamChunk {
                session_id: sid.to_string(),
                text: format!("start:{prompt}"),
                parent_tool_use_id: None,
            },
        );
        if let Some(mut h) = hold {
            let _ = h.wait_for(|v| *v).await;
        }
        self.emit(
            sid,
            grein_acp::DriverEvent::StreamChunk {
                session_id: sid.to_string(),
                text: format!("reply:{prompt}"),
                parent_tool_use_id: None,
            },
        );
        self.emit(
            sid,
            grein_acp::DriverEvent::PromptCompleted {
                session_id: sid.to_string(),
                stop_reason: "end_turn".into(),
                usage: None,
            },
        );
        Ok(())
    }
    async fn submit_prompt_with_images(
        &self,
        sid: &str,
        prompt: &str,
        _: &[grein_acp::AcpImageAttachment],
    ) -> Result<(), grein_acp::AgentDriverError> {
        self.submit_prompt(sid, prompt).await
    }
    async fn shutdown(&self) -> Result<(), grein_acp::AgentDriverError> {
        Ok(())
    }
}

struct GateFactory(Arc<GateDriver>);

#[async_trait::async_trait]
impl grein_acp::AgentDriverFactory for GateFactory {
    async fn spawn(
        &self,
        _: &grein_acp::AcpSpawnConfig,
    ) -> Result<Arc<dyn grein_acp::AgentDriver>, grein_acp::AgentDriverError> {
        Ok(Arc::clone(&self.0) as Arc<dyn grein_acp::AgentDriver>)
    }
}

async fn open_gate_engine(
    dir: &Path,
) -> (
    Arc<std::sync::Mutex<GateDriverState>>,
    Arc<InProcessEngine>,
    String,
) {
    let storage = Arc::new(grein_core::storage::sqlite::SqliteStorage::in_memory().unwrap());
    let state = Arc::new(std::sync::Mutex::new(GateDriverState::default()));
    let driver = Arc::new(GateDriver::new(Arc::clone(&state)));
    let provider = super::super::RegisteredAgentProvider {
        id: "gate".into(),
        plugin_id: "agent.gate".into(),
        display_name: "Gate".into(),
        kind: "acp".into(),
        available: true,
        executable: Some("/bin/gate".into()),
        args: Vec::new(),
        auth_method: None,
        install_hint: None,
        driver_factory: Arc::new(GateFactory(driver)),
        subagent_observer: Arc::new(crate::subagent_watch::NoopSubagentObserver::new()),
        quota_provider: None,
    };
    let mut deps = super::super::EngineDependencies::for_storage(storage, dir.to_path_buf(), None);
    deps.providers = vec![provider];
    let engine = Arc::new(InProcessEngine::with_dependencies(deps).unwrap());
    let main = engine.ensure_main_thread().await.unwrap();
    engine
        .switch_thread_provider(&main.thread_id, "gate")
        .await
        .unwrap();
    (state, engine, main.thread_id)
}

#[tokio::test]
async fn steer_cancel_gate_prevents_cancelling_steered_turn_and_rolls_back_on_error() {
    let temp = tempfile::tempdir().unwrap();
    let (state, engine, tid) = open_gate_engine(temp.path()).await;
    let mut rx = engine.subscribe_tui_events();
    let (hold_tx1, hold_rx1) = tokio::sync::watch::channel(false);
    let (cancel_entered_tx, mut cancel_entered_rx) = tokio::sync::watch::channel(false);
    let (cancel_release_tx, cancel_release_rx) = tokio::sync::watch::channel(false);
    {
        let mut g = state.lock().unwrap();
        g.hold_prompt = Some(hold_rx1);
        g.cancel_entered = Some(cancel_entered_tx);
        g.cancel_release = Some(cancel_release_rx);
    }

    engine
        .enqueue_thread_turn(&tid, "HOLD turn 1", &[])
        .await
        .unwrap();
    wait_for_event(&mut rx, |e| matches!(e, TuiEngineEvent::StreamChunk { content, .. } if content.contains("start:HOLD turn 1"))).await;
    let steer_fut = tokio::spawn({
        let (eng, tid_c) = (Arc::clone(&engine), tid.clone());
        async move { eng.steer_thread_turn(&tid_c, "steered prompt", &[]).await }
    });
    timeout(Duration::from_secs(2), cancel_entered_rx.wait_for(|v| *v))
        .await
        .unwrap()
        .unwrap();

    let _ = hold_tx1.send(true);
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(
        state.lock().unwrap().prompts,
        vec!["HOLD turn 1".to_string()]
    );

    let _ = cancel_release_tx.send(true);
    assert!(!steer_fut.await.unwrap().expect("steer ok").started);
    wait_for_event(&mut rx, |e| matches!(e, TuiEngineEvent::UserTurnStarted { content, .. } if content == "steered prompt")).await;
    wait_for_event(
        &mut rx,
        |e| matches!(e, TuiEngineEvent::ThreadStatusChanged { status, .. } if status == "idle"),
    )
    .await;
    assert_eq!(state.lock().unwrap().cancelled_at_prompt_count, vec![1]);

    let (hold_tx2, hold_rx2) = tokio::sync::watch::channel(false);
    let (cancel_entered_tx2, mut cancel_entered_rx2) = tokio::sync::watch::channel(false);
    {
        let mut g = state.lock().unwrap();
        g.hold_prompt = Some(hold_rx2);
        g.cancel_entered = Some(cancel_entered_tx2);
        g.cancel_release = None;
        g.cancel_fail = true;
    }
    engine
        .enqueue_thread_turn(&tid, "HOLD turn 2", &[])
        .await
        .unwrap();
    wait_for_event(&mut rx, |e| matches!(e, TuiEngineEvent::StreamChunk { content, .. } if content.contains("start:HOLD turn 2"))).await;
    let steered = engine
        .steer_thread_turn(&tid, "force-aborted steer", &[])
        .await
        .expect("steer must succeed when force-abort unwinds after cancel_session error");
    assert!(!steered.started);
    timeout(Duration::from_secs(2), cancel_entered_rx2.wait_for(|v| *v))
        .await
        .unwrap()
        .unwrap();
    let _ = hold_tx2.send(true);
    wait_for_event(&mut rx, |e| matches!(e, TuiEngineEvent::UserTurnStarted { content, .. } if content == "force-aborted steer")).await;
    wait_for_event(
        &mut rx,
        |e| matches!(e, TuiEngineEvent::ThreadStatusChanged { status, .. } if status == "idle"),
    )
    .await;
    engine.shutdown().await;
}

#[tokio::test]
async fn image_only_prompt_emits_empty_user_turn_started_and_hydrates_marker() {
    let temp = tempfile::tempdir().unwrap();
    let (_state, engine, tid) = open_gate_engine(temp.path()).await;
    let mut rx = engine.subscribe_tui_events();
    let att = ImageAttachment {
        mime_type: "image/png".into(),
        data_base64: "AQID".into(),
        label: Some("shot.png".into()),
    };
    engine
        .enqueue_thread_turn(&tid, "", std::slice::from_ref(&att))
        .await
        .unwrap();
    let ev = wait_for_event(&mut rx, |e| {
        matches!(e, TuiEngineEvent::UserTurnStarted { .. })
    })
    .await;
    assert!(
        matches!(&ev, TuiEngineEvent::UserTurnStarted { content, attachment_count: 1, .. } if content.is_empty()),
        "{ev:?}"
    );
    wait_for_event(
        &mut rx,
        |e| matches!(e, TuiEngineEvent::ThreadStatusChanged { status, .. } if status == "idle"),
    )
    .await;
    assert_eq!(
        engine.get_thread_transcript(&tid).await.unwrap()[0].content,
        "[1 image attachment(s)]"
    );
    engine.shutdown().await;
}

#[tokio::test]
async fn reset_thread_session_clears_queue_and_resume_preserves_live_queue() {
    let temp = tempfile::tempdir().unwrap();
    let (state, engine, tid) = open_gate_engine(temp.path()).await;
    let mut rx = engine.subscribe_tui_events();
    let (hold_tx, hold_rx) = tokio::sync::watch::channel(false);
    state.lock().unwrap().hold_prompt = Some(hold_rx);

    engine
        .enqueue_thread_turn(&tid, "HOLD initial", &[])
        .await
        .unwrap();
    wait_for_event(&mut rx, |e| matches!(e, TuiEngineEvent::StreamChunk { content, .. } if content.contains("start:HOLD initial"))).await;
    engine
        .enqueue_thread_turn(&tid, "queued item", &[])
        .await
        .unwrap();

    let eng_cancel = Arc::clone(&engine);
    let tid_cancel = tid.clone();
    let cancel_task = tokio::spawn(async move { eng_cancel.cancel_turn(&tid_cancel).await });
    let _ = hold_tx.send(true);
    cancel_task.await.unwrap().unwrap();
    wait_for_event(
        &mut rx,
        |e| matches!(e, TuiEngineEvent::ThreadStatusChanged { status, .. } if status == "idle"),
    )
    .await;

    let port = EngineClientPort::new_with_mode(Arc::clone(&engine), InitialSessionMode::Agent);
    let resumed = timeout(
        Duration::from_secs(5),
        port.resume_agent_session(&tid, "gate-sess-1", None, None),
    )
    .await
    .expect("resume must not hang")
    .unwrap();
    assert!(resumed.queue_paused);
    assert_eq!(resumed.queued_turns.len(), 1);
    assert_eq!(resumed.queued_turns[0].content, "queued item");

    while rx.try_recv().is_ok() {}
    engine.reset_thread_session(&tid).await.unwrap();
    wait_for_event(&mut rx, |e| matches!(e, TuiEngineEvent::TurnQueueUpdated { thread_id, queued, paused } if thread_id == &tid && queued.is_empty() && !*paused)).await;
    assert!(engine.list_turn_queues().await.unwrap().is_empty());
    engine.shutdown().await;
}

#[tokio::test]
async fn cancel_turn_on_idle_cached_session_does_not_pause_queue() {
    let temp = tempfile::tempdir().unwrap();
    let (_state, engine, tid) = open_gate_engine(temp.path()).await;
    let mut rx = engine.subscribe_tui_events();
    engine
        .enqueue_thread_turn(&tid, "warmup", &[])
        .await
        .unwrap();
    wait_for_event(
        &mut rx,
        |e| matches!(e, TuiEngineEvent::ThreadStatusChanged { status, .. } if status == "idle"),
    )
    .await;
    while rx.try_recv().is_ok() {}

    engine.cancel_turn(&tid).await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    while let Ok(ev) = rx.try_recv() {
        assert!(
            !matches!(ev, TuiEngineEvent::TurnQueueUpdated { paused: true, .. }),
            "idle cancel_turn must not pause: {ev:?}"
        );
    }
    assert!(engine.list_turn_queues().await.unwrap().is_empty());
    engine.shutdown().await;
}

#[tokio::test]
async fn worker_pauses_remaining_queue_on_turn_error() {
    let temp = tempfile::tempdir().unwrap();
    let (state, engine, tid) = open_gate_engine(temp.path()).await;
    let mut rx = engine.subscribe_tui_events();
    let (hold_tx, hold_rx) = tokio::sync::watch::channel(false);
    {
        let mut g = state.lock().unwrap();
        g.hold_prompt = Some(hold_rx);
        g.fail_on_substring = Some("BOOM".into());
    }
    engine
        .enqueue_thread_turn(&tid, "HOLD first", &[])
        .await
        .unwrap();
    wait_for_event(
        &mut rx,
        |e| matches!(e, TuiEngineEvent::UserTurnStarted { content, .. } if content == "HOLD first"),
    )
    .await;
    engine
        .enqueue_thread_turn(&tid, "BOOM second", &[])
        .await
        .unwrap();
    engine
        .enqueue_thread_turn(&tid, "third should pause", &[])
        .await
        .unwrap();
    let _ = hold_tx.send(true);

    wait_for_event(&mut rx, |e| matches!(e, TuiEngineEvent::TurnQueueUpdated { thread_id, queued, paused: true } if thread_id == &tid && queued.len() == 1 && queued[0].content == "third should pause")).await;
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(!state
        .lock()
        .unwrap()
        .prompts
        .iter()
        .any(|p| p == "third should pause"));
    engine.shutdown().await;
}
