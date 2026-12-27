// Requires Wave 1 contract merge:
// Targets shared DTOs (`QueuedTurnSummary`, `EnqueueTurnResult`, `RemovedQueuedTurn`),
// `EngineStreamEvent::{UserTurnStarted, TurnQueueUpdated, ThreadTranscriptUpdated}`, and
// `TuiEnginePort::{enqueue_thread_turn, edit_queued_turn, remove_queued_turn, resume_turn_queue, steer_thread_turn}`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use grein_acp::{
    AcpInitializeResult, AcpMcpServer, AcpSessionCapabilities, AcpSessionInfo, AcpSpawnConfig,
    AgentDriver, AgentDriverError, AgentDriverFactory, DriverEvent,
};
use grein_cli::bootstrap::adapter::{EngineClientPort, InitialSessionMode, LazyPrefsRepository};
use grein_cli::bootstrap::{engine_deps_for_storage, open_engine_with_config};
use grein_cli::daemon::run_daemon_with_engine;
use grein_cli::engine::{
    AcpBackendConfig, AgentTurnPort, EngineClient, InProcessEngine, RegisteredAgentProvider,
    ThreadUseCasePort, UnixSocketEngineClient,
};
use grein_cli::subagent_watch::NoopSubagentObserver;
use grein_core::port::dto::{
    EngineStreamEvent, EnqueueTurnResult, QueuedTurnSummary, RemovedQueuedTurn,
};
use grein_core::storage::sqlite::SqliteStorage;
use grein_tui::app::App;
use grein_tui::engine_port::{TuiEngineEvent, TuiEnginePort};
use grein_tui::runner::{apply_engine_event, apply_hydrated_session};
use grein_tui::transcript::{TranscriptBlock, UserTurnStatus};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, Notify};
use tokio::time::timeout;

#[derive(Default)]
struct ControlledDriverState {
    prompts: Vec<(String, String)>,
    cancelled_sessions: Vec<String>,
    loaded_sessions: Vec<String>,
    hold_next_turn: Option<Arc<Notify>>,
    turn_started_notify: Option<Arc<Notify>>,
}

struct ControlledAcpDriver {
    running: AtomicBool,
    seq: AtomicU32,
    subscribers: Mutex<HashMap<String, mpsc::UnboundedSender<DriverEvent>>>,
    state: Arc<Mutex<ControlledDriverState>>,
}

impl ControlledAcpDriver {
    fn new(state: Arc<Mutex<ControlledDriverState>>) -> Self {
        Self {
            running: AtomicBool::new(true),
            seq: AtomicU32::new(1),
            subscribers: Mutex::new(HashMap::new()),
            state,
        }
    }

    fn emit(&self, session_id: &str, event: DriverEvent) {
        if let Some(tx) = self.subscribers.lock().unwrap().get(session_id) {
            let _ = tx.send(event);
        }
    }
}

#[async_trait]
impl AgentDriver for ControlledAcpDriver {
    fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    async fn initialize(&self) -> Result<AcpInitializeResult, AgentDriverError> {
        Ok(AcpInitializeResult {
            protocol_version: 1,
            agent_name: Some("controlled-w1-stub".into()),
            agent_version: Some("1.0".into()),
            supports_system_prompt_append: true,
            supports_image_prompts: false,
            load_session: true,
            session_capabilities: AcpSessionCapabilities {
                list: true,
                load: true,
                resume: true,
                fork: false,
            },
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
        let n = self.seq.fetch_add(1, Ordering::Relaxed);
        Ok(AcpSessionInfo {
            session_id: format!("w1-sess-{n}"),
            ..AcpSessionInfo::default()
        })
    }

    async fn load_session(
        &self,
        session_id: &str,
        _cwd: &Path,
        _mcp_servers: &[AcpMcpServer],
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        self.state
            .lock()
            .unwrap()
            .loaded_sessions
            .push(session_id.to_string());
        self.emit(
            session_id,
            DriverEvent::UserMessageChunk {
                session_id: session_id.to_string(),
                text: "resumed user prompt".to_string(),
            },
        );
        self.emit(
            session_id,
            DriverEvent::StreamChunk {
                session_id: session_id.to_string(),
                text: "resumed assistant reply".to_string(),
                parent_tool_use_id: None,
            },
        );
        Ok(AcpSessionInfo {
            session_id: session_id.to_string(),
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
        _option_id: Option<&str>,
    ) -> Result<(), AgentDriverError> {
        Ok(())
    }

    async fn cancel_session(&self, session_id: &str) -> Result<(), AgentDriverError> {
        let hold = {
            let mut guard = self.state.lock().unwrap();
            guard.cancelled_sessions.push(session_id.to_string());
            guard.hold_next_turn.take()
        };
        if let Some(notify) = hold {
            notify.notify_waiters();
        }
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
        let (hold, started_notify) = {
            let mut guard = self.state.lock().unwrap();
            guard
                .prompts
                .push((session_id.to_string(), prompt.to_string()));
            let hold = if prompt.contains("HOLD") {
                guard.hold_next_turn.clone()
            } else {
                None
            };
            (hold, guard.turn_started_notify.clone())
        };
        if let Some(notify) = started_notify {
            notify.notify_one();
        }
        self.emit(
            session_id,
            DriverEvent::StreamChunk {
                session_id: session_id.to_string(),
                text: format!("part1:{prompt}"),
                parent_tool_use_id: None,
            },
        );
        if let Some(gate) = hold {
            gate.notified().await;
        }
        let was_cancelled = {
            let guard = self.state.lock().unwrap();
            guard.cancelled_sessions.iter().any(|s| s == session_id) && prompt.contains("HOLD")
        };
        let stop_reason = if was_cancelled {
            "cancelled"
        } else {
            self.emit(
                session_id,
                DriverEvent::StreamChunk {
                    session_id: session_id.to_string(),
                    text: " done".to_string(),
                    parent_tool_use_id: None,
                },
            );
            "end_turn"
        };
        self.emit(
            session_id,
            DriverEvent::PromptCompleted {
                session_id: session_id.to_string(),
                stop_reason: stop_reason.into(),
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

struct SharedControlledFactory {
    driver: Arc<ControlledAcpDriver>,
}

#[async_trait]
impl AgentDriverFactory for SharedControlledFactory {
    async fn spawn(
        &self,
        _config: &AcpSpawnConfig,
    ) -> Result<Arc<dyn AgentDriver>, AgentDriverError> {
        Ok(Arc::clone(&self.driver) as Arc<dyn AgentDriver>)
    }
}

async fn spawn_daemon_with_controlled_driver(
    temp_dir: &Path,
) -> (
    PathBuf,
    Arc<Mutex<ControlledDriverState>>,
    Arc<InProcessEngine>,
    tokio::task::JoinHandle<()>,
) {
    let db_path = temp_dir.join("session.db");
    let sock_path = temp_dir.join("daemon.sock");
    let storage = Arc::new(SqliteStorage::open(&db_path).expect("sqlite"));
    let state = Arc::new(Mutex::new(ControlledDriverState::default()));
    let driver = Arc::new(ControlledAcpDriver::new(Arc::clone(&state)));

    let provider = RegisteredAgentProvider {
        id: "alpha".to_string(),
        plugin_id: "agent.alpha".to_string(),
        display_name: "Alpha".to_string(),
        kind: "acp".to_string(),
        available: true,
        executable: Some("/bin/alpha".to_string()),
        args: Vec::new(),
        auth_method: None,
        install_hint: None,
        driver_factory: Arc::new(SharedControlledFactory { driver }),
        subagent_observer: Arc::new(NoopSubagentObserver::new()),
        quota_provider: None,
    };

    let mut deps = engine_deps_for_storage(storage, temp_dir.to_path_buf(), None);
    deps.providers = vec![provider];
    let engine = Arc::new(InProcessEngine::with_dependencies(deps).expect("engine"));
    engine.set_state_dir(temp_dir.to_path_buf());
    let main = engine.ensure_main_thread().await.expect("ensure main");
    engine
        .switch_thread_provider(&main.thread_id, "alpha")
        .await
        .expect("select alpha provider");

    let daemon_task = tokio::spawn({
        let sock = sock_path.clone();
        let eng = Arc::clone(&engine);
        async move {
            let _ = run_daemon_with_engine(sock, eng).await;
        }
    });

    for _ in 0..50 {
        if sock_path.exists() && UnixStream::connect(&sock_path).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    (sock_path, state, engine, daemon_task)
}

async fn connect_tui_port(sock_path: &Path) -> EngineClientPort<EngineClient> {
    let sock = UnixSocketEngineClient::connect(sock_path)
        .await
        .expect("connect unix socket");
    let port = EngineClientPort::new_with_mode_and_prefs(
        EngineClient::socket(sock),
        InitialSessionMode::Agent,
        Arc::new(LazyPrefsRepository::for_path(None)),
    );
    let _ = port.hydrate_session().await.expect("hydrate");
    port
}

fn active_user_turn_statuses(app: &App, thread_id: &str) -> Vec<(String, UserTurnStatus)> {
    app.thread_store
        .thread_blocks
        .get(thread_id)
        .map(|blocks| {
            blocks
                .blocks
                .iter()
                .filter_map(|b| match b {
                    TranscriptBlock::UserTurn {
                        content, status, ..
                    } => Some((content.clone(), *status)),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn multi_instance_live_prompt_sync_and_active_pickup_indicator() {
    let temp = tempfile::tempdir().expect("tempdir");
    let (sock_path, state, engine, daemon_task) =
        spawn_daemon_with_controlled_driver(temp.path()).await;
    let main = engine.ensure_main_thread().await.expect("main");

    let hold = Arc::new(Notify::new());
    let started = Arc::new(Notify::new());
    {
        let mut guard = state.lock().unwrap();
        guard.hold_next_turn = Some(Arc::clone(&hold));
        guard.turn_started_notify = Some(Arc::clone(&started));
    }

    let client_a = connect_tui_port(&sock_path).await;
    let client_b = connect_tui_port(&sock_path).await;
    let mut rx_a = client_a.subscribe_events().await.expect("sub a");
    let mut rx_b = client_b.subscribe_events().await.expect("sub b");

    let mut app_b = App::new();
    apply_hydrated_session(
        &mut app_b,
        &client_b.hydrate_session().await.expect("hydrate b"),
    );

    let res: EnqueueTurnResult = client_a
        .enqueue_thread_turn(&main.thread_id, "HOLD prompt from window A", &[])
        .await
        .expect("enqueue idle turn");
    assert!(
        res.started,
        "idle turn must dispatch immediately, got: {res:?}"
    );

    timeout(Duration::from_secs(2), started.notified())
        .await
        .expect("driver started prompt");

    let mut saw_a_started = false;
    let mut saw_b_started = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline && !(saw_a_started && saw_b_started) {
        if let Ok(Some(TuiEngineEvent::UserTurnStarted { ref thread_id, .. })) =
            timeout(Duration::from_millis(50), rx_a.recv()).await
        {
            if thread_id == &main.thread_id {
                saw_a_started = true;
            }
        }
        if let Ok(Some(ev)) = timeout(Duration::from_millis(50), rx_b.recv()).await {
            if let TuiEngineEvent::UserTurnStarted { ref thread_id, .. } = ev {
                if thread_id == &main.thread_id {
                    saw_b_started = true;
                }
            }
            apply_engine_event(&mut app_b, ev);
        }
    }
    assert!(saw_a_started, "window A must receive UserTurnStarted");
    assert!(
        saw_b_started,
        "window B must receive live UserTurnStarted broadcast"
    );

    let statuses_active = active_user_turn_statuses(&app_b, &main.thread_id);
    assert!(
        statuses_active
            .iter()
            .any(|(c, st)| c == "HOLD prompt from window A" && *st == UserTurnStatus::Active),
        "window B must render window A's prompt with Active status: {statuses_active:?}"
    );

    hold.notify_waiters();

    let mut saw_b_completed = false;
    let deadline_done = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline_done && !saw_b_completed {
        if let Ok(Some(ev)) = timeout(Duration::from_millis(80), rx_b.recv()).await {
            if matches!(&ev, TuiEngineEvent::TurnCompleted { thread_id, .. } if thread_id == &main.thread_id)
            {
                saw_b_completed = true;
            }
            apply_engine_event(&mut app_b, ev);
        }
    }
    assert!(saw_b_completed, "window B must receive TurnCompleted");

    let statuses_done = active_user_turn_statuses(&app_b, &main.thread_id);
    assert!(
        statuses_done
            .iter()
            .any(|(c, st)| c == "HOLD prompt from window A" && *st == UserTurnStatus::Completed),
        "finished user turn must transition pickup indicator to Completed: {statuses_done:?}"
    );

    daemon_task.abort();
}

#[tokio::test]
async fn busy_enqueue_drains_sequentially_without_interleaving_and_broadcasts_queue_updates() {
    let temp = tempfile::tempdir().expect("tempdir");
    let (sock_path, state, engine, daemon_task) =
        spawn_daemon_with_controlled_driver(temp.path()).await;
    let main = engine.ensure_main_thread().await.expect("main");

    let hold = Arc::new(Notify::new());
    let started = Arc::new(Notify::new());
    {
        let mut guard = state.lock().unwrap();
        guard.hold_next_turn = Some(Arc::clone(&hold));
        guard.turn_started_notify = Some(Arc::clone(&started));
    }

    let client_a = connect_tui_port(&sock_path).await;
    let client_b = connect_tui_port(&sock_path).await;
    let mut rx_b = client_b.subscribe_events().await.expect("sub b");

    let first_res = client_a
        .enqueue_thread_turn(&main.thread_id, "HOLD first active", &[])
        .await
        .expect("start active");
    assert!(first_res.started);
    timeout(Duration::from_secs(2), started.notified())
        .await
        .expect("active started");

    let q1: EnqueueTurnResult = client_a
        .enqueue_thread_turn(&main.thread_id, "queued-alpha", &[])
        .await
        .expect("enqueue alpha");
    let q2: EnqueueTurnResult = client_b
        .enqueue_thread_turn(&main.thread_id, "queued-beta", &[])
        .await
        .expect("enqueue beta");
    assert!(!q1.started);
    assert!(!q2.started);

    // Verify client_b observes TurnQueueUpdated with both items before active turn finishes.
    let mut saw_two_queued = false;
    let deadline_q = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline_q {
        if let Ok(Some(EngineStreamEvent::TurnQueueUpdated {
            ref thread_id,
            ref queued,
            paused,
            ..
        })) = timeout(Duration::from_millis(80), rx_b.recv()).await
        {
            if thread_id == &main.thread_id && queued.len() == 2 && !paused {
                let prompts: Vec<&str> = queued
                    .iter()
                    .map(|i: &QueuedTurnSummary| i.content.as_str())
                    .collect();
                assert_eq!(prompts, vec!["queued-alpha", "queued-beta"]);
                saw_two_queued = true;
                break;
            }
        }
    }
    assert!(
        saw_two_queued,
        "expected TurnQueueUpdated with 2 queued prompts"
    );

    // Active turn must still be the ONLY prompt dispatched to ACP so far (no interleaving).
    assert_eq!(state.lock().unwrap().prompts.len(), 1);

    // Release active turn; queued-alpha and queued-beta must drain in strict FIFO order.
    hold.notify_waiters();

    let deadline_drain = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline_drain {
        if state.lock().unwrap().prompts.len() >= 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let dispatched: Vec<String> = state
        .lock()
        .unwrap()
        .prompts
        .iter()
        .map(|(_, p)| p.clone())
        .collect();
    assert_eq!(
        dispatched,
        vec![
            "HOLD first active".to_string(),
            "queued-alpha".to_string(),
            "queued-beta".to_string()
        ]
    );

    // Wait for SQLite transcript to finish persisting all 3 pairs in exact order.
    let deadline_db = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        let turns = engine
            .get_thread_transcript(&main.thread_id)
            .await
            .expect("transcript");
        if turns.len() >= 6 || tokio::time::Instant::now() >= deadline_db {
            let pairs: Vec<(&str, &str)> = turns
                .iter()
                .map(|t| (t.role.as_str(), t.content.as_str()))
                .collect();
            assert_eq!(
                pairs,
                vec![
                    ("user", "HOLD first active"),
                    ("assistant", "part1:HOLD first active done"),
                    ("user", "queued-alpha"),
                    ("assistant", "part1:queued-alpha done"),
                    ("user", "queued-beta"),
                    ("assistant", "part1:queued-beta done"),
                ]
            );
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    daemon_task.abort();
}

#[tokio::test]
async fn steer_edit_remove_pause_and_resume_queue_lifecycle() {
    let temp = tempfile::tempdir().expect("tempdir");
    let (sock_path, state, engine, daemon_task) =
        spawn_daemon_with_controlled_driver(temp.path()).await;
    let main = engine.ensure_main_thread().await.expect("main");

    let hold = Arc::new(Notify::new());
    let started = Arc::new(Notify::new());
    {
        let mut guard = state.lock().unwrap();
        guard.hold_next_turn = Some(Arc::clone(&hold));
        guard.turn_started_notify = Some(Arc::clone(&started));
    }

    let client = connect_tui_port(&sock_path).await;
    let mut rx = client.subscribe_events().await.expect("sub");

    client
        .enqueue_thread_turn(&main.thread_id, "HOLD initial slow", &[])
        .await
        .expect("start slow");
    timeout(Duration::from_secs(2), started.notified())
        .await
        .expect("slow started");

    // Queue two turns, edit latest (pops it back), then remove the remaining one.
    let q1 = client
        .enqueue_thread_turn(&main.thread_id, "queued-one", &[])
        .await
        .expect("q1");
    let q2 = client
        .enqueue_thread_turn(&main.thread_id, "queued-two", &[])
        .await
        .expect("q2");

    client
        .edit_queued_turn(&main.thread_id, &q2.queue_id, "queued-two-edited")
        .await
        .expect("edit latest");
    let popped: RemovedQueuedTurn = client
        .remove_queued_turn(&main.thread_id, &q2.queue_id)
        .await
        .expect("remove edited q2");
    assert_eq!(popped.content, "queued-two-edited");

    let removed = client
        .remove_queued_turn(&main.thread_id, &q1.queue_id)
        .await
        .expect("remove q1");
    assert_eq!(removed.content, "queued-one");

    // Re-queue one turn, then cancel active turn (Ctrl+C semantics -> pauses queue!).
    let _q3 = client
        .enqueue_thread_turn(&main.thread_id, "paused-item", &[])
        .await
        .expect("q3");
    client
        .cancel_turn(&main.thread_id)
        .await
        .expect("cancel active turn");

    // Confirm queue entered paused=true and "paused-item" did NOT auto-fire.
    let mut saw_paused = false;
    let deadline_pause = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline_pause {
        if let Ok(Some(EngineStreamEvent::TurnQueueUpdated {
            ref thread_id,
            ref queued,
            paused,
            ..
        })) = timeout(Duration::from_millis(80), rx.recv()).await
        {
            if thread_id == &main.thread_id && paused && queued.len() == 1 {
                saw_paused = true;
                break;
            }
        }
    }
    assert!(saw_paused, "cancel_turn must pause non-empty turn queue");
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(
        state.lock().unwrap().prompts.len(),
        1,
        "paused queue must not auto-fire queued prompt after cancel"
    );

    // Resume queue -> "paused-item" executes now.
    client
        .resume_turn_queue(&main.thread_id)
        .await
        .expect("resume queue");

    let deadline_resume = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline_resume {
        if state.lock().unwrap().prompts.len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(state.lock().unwrap().prompts[1].1, "paused-item");

    // Wait for idle, then start another slow turn and test steer_thread_turn (Ctrl+Enter).
    tokio::time::sleep(Duration::from_millis(50)).await;
    let hold2 = Arc::new(Notify::new());
    let started2 = Arc::new(Notify::new());
    {
        let mut guard = state.lock().unwrap();
        guard.cancelled_sessions.clear();
        guard.hold_next_turn = Some(Arc::clone(&hold2));
        guard.turn_started_notify = Some(Arc::clone(&started2));
    }

    client
        .enqueue_thread_turn(&main.thread_id, "HOLD to be steered", &[])
        .await
        .expect("start hold2");
    timeout(Duration::from_secs(2), started2.notified())
        .await
        .expect("hold2 started");

    let _q_behind = client
        .enqueue_thread_turn(&main.thread_id, "behind-steer", &[])
        .await
        .expect("enqueue behind steer");

    client
        .steer_thread_turn(&main.thread_id, "urgent-steer-now", &[])
        .await
        .expect("steer");

    let deadline_steer = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline_steer {
        let ready = {
            let guard = state.lock().unwrap();
            guard.prompts.iter().any(|(_, p)| p == "urgent-steer-now")
        };
        if ready {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let guard = state.lock().unwrap();
    assert!(
        !guard.cancelled_sessions.is_empty(),
        "steer_thread_turn must cancel the active ACP session"
    );
    let steer_pos = guard
        .prompts
        .iter()
        .position(|(_, p)| p == "urgent-steer-now")
        .expect("urgent-steer-now dispatched");
    if let Some(behind_pos) = guard.prompts.iter().position(|(_, p)| p == "behind-steer") {
        assert!(
            steer_pos < behind_pos,
            "steer must execute ahead of queued items"
        );
    }

    drop(guard);
    daemon_task.abort();
}

#[tokio::test]
async fn resume_agent_session_broadcasts_thread_transcript_updated_to_peers() {
    let temp = tempfile::tempdir().expect("tempdir");
    let (sock_path, _state, engine, daemon_task) =
        spawn_daemon_with_controlled_driver(temp.path()).await;
    let main = engine.ensure_main_thread().await.expect("main");

    let client_a = connect_tui_port(&sock_path).await;
    let client_b = connect_tui_port(&sock_path).await;
    let mut rx_b = client_b.subscribe_events().await.expect("sub b");

    let resumed = client_a
        .resume_agent_session(&main.thread_id, "hist-w1", None, Some("Resumed Chat"))
        .await
        .expect("resume session");

    let mut saw_transcript_broadcast = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(EngineStreamEvent::ThreadTranscriptUpdated {
            ref thread_id,
            ref turns,
            ..
        })) = timeout(Duration::from_millis(80), rx_b.recv()).await
        {
            if thread_id == &resumed.id && turns.len() >= 2 {
                assert!(turns
                    .iter()
                    .any(|t| t.content.contains("resumed user prompt")));
                assert!(turns
                    .iter()
                    .any(|t| t.content.contains("resumed assistant reply")));
                saw_transcript_broadcast = true;
                break;
            }
        }
    }
    assert!(
        saw_transcript_broadcast,
        "window B must receive ThreadTranscriptUpdated after window A runs /:resume"
    );

    daemon_task.abort();
}

#[tokio::test]
async fn fake_acp_server_socket_enqueue_and_steer_smoke() {
    let temp = tempfile::tempdir().expect("tempdir");
    let db_path = temp.path().join("fake_acp.db");
    let sock_path = temp.path().join("fake_acp.sock");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_acp_server.py");
    assert!(script.exists(), "missing {}", script.display());

    let cfg = AcpBackendConfig {
        command: "python3".to_string(),
        args: vec![script.to_string_lossy().into_owned()],
        auth_method: Some("oauth-personal".to_string()),
        cwd: temp.path().to_path_buf(),
    };
    let engine = Arc::new(
        open_engine_with_config(&db_path, temp.path().to_path_buf(), Some(cfg))
            .expect("open engine"),
    );
    let main = engine.ensure_main_thread().await.expect("main");

    let daemon_task = tokio::spawn({
        let sock = sock_path.clone();
        let eng = Arc::clone(&engine);
        async move {
            let _ = run_daemon_with_engine(sock, eng).await;
        }
    });
    for _ in 0..50 {
        if sock_path.exists() && UnixStream::connect(&sock_path).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    let client = connect_tui_port(&sock_path).await;
    let mut rx = client.subscribe_events().await.expect("sub");

    client
        .enqueue_thread_turn(&main.thread_id, "STREAM_SLOW", &[])
        .await
        .expect("start slow");
    // Wait until PART1 starts streaming so FakeAcpServer is genuinely busy.
    let deadline_part1 = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline_part1 {
        if let Ok(Some(TuiEngineEvent::StreamChunk { content, .. })) =
            timeout(Duration::from_millis(80), rx.recv()).await
        {
            if content.contains("PART1") {
                break;
            }
        }
    }

    let q_res = client
        .enqueue_thread_turn(&main.thread_id, "ECHO_LAST_PROMPT queued-after-slow", &[])
        .await
        .expect("enqueue while busy");
    assert!(!q_res.started);

    client
        .steer_thread_turn(&main.thread_id, "ECHO_LAST_PROMPT steered-now", &[])
        .await
        .expect("steer");

    let deadline_done = tokio::time::Instant::now() + Duration::from_secs(4);
    let mut seen_chunks = String::new();
    while tokio::time::Instant::now() < deadline_done {
        if let Ok(Some(TuiEngineEvent::StreamChunk { content, .. })) =
            timeout(Duration::from_millis(80), rx.recv()).await
        {
            seen_chunks.push_str(&content);
            if seen_chunks.contains("ECHO_LAST_PROMPT steered-now") {
                break;
            }
        }
    }
    assert!(
        seen_chunks.contains("ECHO_LAST_PROMPT steered-now"),
        "expected steered turn response from fake_acp_server.py, got: {seen_chunks:?}"
    );

    daemon_task.abort();
}
