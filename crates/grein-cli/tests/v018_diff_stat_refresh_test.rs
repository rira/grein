use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use grein_acp::{
    AcpInitializeResult, AcpSessionInfo, AcpSpawnConfig, AgentDriver, AgentDriverError,
    AgentDriverFactory, DriverEvent,
};
use grein_cli::bootstrap::adapter::{EngineClientPort, InitialSessionMode, LazyPrefsRepository};
use grein_cli::bootstrap::engine_deps_for_storage;
use grein_cli::engine::{
    dispatch_json_rpc, AgentTurnPort, InProcessEngine, RegisteredAgentProvider, ShellUseCasePort,
    ThreadUseCasePort, UnixSocketEngineClient, WorktreeUseCasePort,
};
use grein_cli::subagent_watch::NoopSubagentObserver;
use grein_core::port::dto::{EngineStreamEvent, WorktreeDiffStat};
use grein_core::port::outbound::SessionRepository;
use grein_core::storage::sqlite::SqliteStorage;
use grein_tui::engine_port::TuiEnginePort;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::sync::{mpsc, Notify};
use tokio::time::timeout;

fn run_git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn init_git_repo(dir: &Path) -> PathBuf {
    std::fs::create_dir_all(dir).expect("mkdir repo");
    run_git(dir, &["init"]);
    run_git(dir, &["config", "user.name", "Grein Test"]);
    run_git(dir, &["config", "user.email", "test@grein.dev"]);
    std::fs::write(dir.join("README.md"), "line1\n").expect("write README");
    run_git(dir, &["add", "."]);
    run_git(dir, &["commit", "-m", "initial"]);
    std::fs::canonicalize(dir).expect("canon repo")
}

struct ScriptedDiffDriver {
    running: AtomicBool,
    next_session_seq: AtomicUsize,
    repo_dir: PathBuf,
    subscribers: Mutex<HashMap<String, Vec<mpsc::UnboundedSender<DriverEvent>>>>,
    early_events: Mutex<HashMap<String, Vec<DriverEvent>>>,
    readonly_release: Arc<Notify>,
}

impl ScriptedDiffDriver {
    fn new(repo_dir: PathBuf) -> Self {
        Self {
            running: AtomicBool::new(true),
            next_session_seq: AtomicUsize::new(1),
            repo_dir,
            subscribers: Mutex::new(HashMap::new()),
            early_events: Mutex::new(HashMap::new()),
            readonly_release: Arc::new(Notify::new()),
        }
    }

    fn emit(&self, session_id: &str, ev: DriverEvent) {
        let subs = self.subscribers.lock().unwrap();
        if let Some(list) = subs.get(session_id) {
            if !list.is_empty() {
                for tx in list {
                    let _ = tx.send(ev.clone());
                }
                return;
            }
        }
        drop(subs);
        self.early_events
            .lock()
            .unwrap()
            .entry(session_id.to_string())
            .or_default()
            .push(ev);
    }
}

#[async_trait]
impl AgentDriver for ScriptedDiffDriver {
    fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    async fn initialize(&self) -> Result<AcpInitializeResult, AgentDriverError> {
        Ok(AcpInitializeResult {
            protocol_version: 1,
            agent_name: Some("diff-stub".into()),
            agent_version: Some("1.0".into()),
            ..Default::default()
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
        let seq = self.next_session_seq.fetch_add(1, Ordering::Relaxed);
        Ok(AcpSessionInfo {
            session_id: format!("diff-sess-{seq}"),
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

    fn subscribe_session(&self, session_id: &str) -> mpsc::UnboundedReceiver<DriverEvent> {
        let (tx, rx) = mpsc::unbounded_channel();
        if let Some(buffered) = self.early_events.lock().unwrap().remove(session_id) {
            for ev in buffered {
                let _ = tx.send(ev);
            }
        }
        self.subscribers
            .lock()
            .unwrap()
            .entry(session_id.to_string())
            .or_default()
            .push(tx);
        rx
    }

    async fn submit_prompt(&self, session_id: &str, prompt: &str) -> Result<(), AgentDriverError> {
        if prompt == "readonly_held" {
            self.emit(
                session_id,
                DriverEvent::ToolCall {
                    session_id: session_id.to_string(),
                    tool_call_id: "tc-read-1".into(),
                    name: "Read".into(),
                    title: "Read README".into(),
                    args: json!({"path": "README.md"}),
                    status: "pending".into(),
                    kind: Some("read".into()),
                    claude_tool_name: None,
                    raw_input: None,
                    parent_tool_use_id: None,
                },
            );
            self.emit(
                session_id,
                DriverEvent::ToolCallUpdate {
                    session_id: session_id.to_string(),
                    tool_call_id: "tc-read-1".into(),
                    name: "Read".into(),
                    title: None,
                    status: "completed".into(),
                    output: "line1\n".into(),
                    kind: Some("read".into()),
                    claude_tool_name: None,
                    raw_input: None,
                    parent_tool_use_id: None,
                },
            );
            self.readonly_release.notified().await;
            self.emit(
                session_id,
                DriverEvent::PromptCompleted {
                    session_id: session_id.to_string(),
                    stop_reason: "end_turn".into(),
                    usage: None,
                },
            );
            return Ok(());
        }

        if prompt == "burst_write" {
            std::fs::write(
                self.repo_dir.join("README.md"),
                "line1\nline2\nline3\n",
            )
            .expect("modify tracked README");
            std::fs::write(
                self.repo_dir.join("new_file.txt"),
                "alpha\nbeta\ngamma\n",
            )
            .expect("write untracked file");

            for idx in 1..=3 {
                let tc_id = format!("tc-write-{idx}");
                self.emit(
                    session_id,
                    DriverEvent::ToolCall {
                        session_id: session_id.to_string(),
                        tool_call_id: tc_id.clone(),
                        name: "Write".into(),
                        title: "Write file".into(),
                        args: json!({"path": "new_file.txt"}),
                        status: "pending".into(),
                        kind: Some("write".into()),
                        claude_tool_name: None,
                        raw_input: None,
                        parent_tool_use_id: None,
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::ToolCallUpdate {
                        session_id: session_id.to_string(),
                        tool_call_id: tc_id,
                        name: "Write".into(),
                        title: None,
                        status: "completed".into(),
                        output: "ok".into(),
                        kind: Some("write".into()),
                        claude_tool_name: None,
                        raw_input: None,
                        parent_tool_use_id: None,
                    },
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            self.emit(
                session_id,
                DriverEvent::PromptCompleted {
                    session_id: session_id.to_string(),
                    stop_reason: "end_turn".into(),
                    usage: None,
                },
            );
            return Ok(());
        }

        if prompt == "cancelled_write" {
            std::fs::write(
                self.repo_dir.join("README.md"),
                "line1\nline2\ncancelled\n",
            )
            .expect("modify README during cancelled turn");
            self.emit(
                session_id,
                DriverEvent::PromptCompleted {
                    session_id: session_id.to_string(),
                    stop_reason: "cancelled".into(),
                    usage: None,
                },
            );
            return Ok(());
        }

        if prompt == "followup_write" {
            std::fs::write(
                self.repo_dir.join("README.md"),
                "line1\nline2\nline3\nline4\n",
            )
            .expect("modify README during followup turn");
            self.emit(
                session_id,
                DriverEvent::PromptCompleted {
                    session_id: session_id.to_string(),
                    stop_reason: "end_turn".into(),
                    usage: None,
                },
            );
            return Ok(());
        }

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

    async fn shutdown(&self) -> Result<(), AgentDriverError> {
        self.running.store(false, Ordering::SeqCst);
        Ok(())
    }
}

struct ScriptedDriverFactory {
    driver: Arc<ScriptedDiffDriver>,
}

#[async_trait]
impl AgentDriverFactory for ScriptedDriverFactory {
    async fn spawn(&self, _cfg: &AcpSpawnConfig) -> Result<Arc<dyn AgentDriver>, AgentDriverError> {
        Ok(Arc::clone(&self.driver) as Arc<dyn AgentDriver>)
    }
}

fn build_engine(repo_dir: &Path, driver: Arc<ScriptedDiffDriver>) -> Arc<InProcessEngine> {
    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory sqlite"));
    let provider = RegisteredAgentProvider {
        id: "diff-stub".into(),
        plugin_id: "agent.diff-stub".into(),
        display_name: "DiffStub".into(),
        kind: "acp".into(),
        available: true,
        executable: Some("/bin/diff-stub".into()),
        args: Vec::new(),
        auth_method: None,
        install_hint: None,
        driver_factory: Arc::new(ScriptedDriverFactory { driver }),
        subagent_observer: Arc::new(NoopSubagentObserver::new()),
        quota_provider: None,
    };
    let mut deps = engine_deps_for_storage(
        storage as Arc<dyn SessionRepository>,
        repo_dir.to_path_buf(),
        None,
    );
    deps.providers = vec![provider];
    Arc::new(InProcessEngine::with_dependencies(deps).expect("engine"))
}

#[tokio::test]
async fn readonly_tool_result_does_not_trigger_worktree_diff_stats_updated() {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo = init_git_repo(&temp.path().join("repo"));
    let driver = Arc::new(ScriptedDiffDriver::new(repo.clone()));
    let engine = build_engine(&repo, Arc::clone(&driver));

    let main = engine.ensure_main_thread().await.expect("ensure main");
    let mut rx = engine.subscribe_tui_events();

    let engine_turn = Arc::clone(&engine);
    let tid = main.thread_id.clone();
    let turn_handle = tokio::spawn(async move {
        engine_turn
            .send_turn_for_thread(&tid, "readonly_held")
            .await
    });

    timeout(Duration::from_secs(2), async {
        loop {
            match rx.recv().await {
                Some(EngineStreamEvent::ToolResult {
                    thread_id,
                    tool_name,
                    is_error,
                    ..
                }) if thread_id == main.thread_id && tool_name == "Read" && !is_error => break,
                Some(other) => {
                    assert!(
                        !matches!(other, EngineStreamEvent::WorktreeDiffStatsUpdated { .. }),
                        "read-only tool must not emit WorktreeDiffStatsUpdated: {other:?}"
                    );
                }
                None => panic!("event stream closed unexpectedly"),
            }
        }
    })
    .await
    .expect("read ToolResult arrived");

    // Wait longer than the 350ms trailing debounce window and confirm zero diff-stat emissions.
    tokio::time::sleep(Duration::from_millis(480)).await;
    while let Ok(ev) = rx.try_recv() {
        assert!(
            !matches!(ev, EngineStreamEvent::WorktreeDiffStatsUpdated { .. }),
            "read-only ToolResult must not trigger WorktreeDiffStatsUpdated, got: {ev:?}"
        );
    }

    driver.readonly_release.notify_waiters();
    turn_handle
        .await
        .expect("join turn")
        .expect("turn completed");
    engine.shutdown().await;
}

#[tokio::test]
async fn mutating_tool_burst_and_turn_completed_coalesce_and_include_untracked_insertions() {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo = init_git_repo(&temp.path().join("repo"));
    let driver = Arc::new(ScriptedDiffDriver::new(repo.clone()));
    let engine = build_engine(&repo, Arc::clone(&driver));

    let main = engine.ensure_main_thread().await.expect("ensure main");
    let mut rx = engine.subscribe_tui_events();

    engine
        .send_turn_for_thread(&main.thread_id, "burst_write")
        .await
        .expect("burst turn");

    let stats = timeout(Duration::from_secs(3), async {
        loop {
            match rx.recv().await {
                Some(EngineStreamEvent::WorktreeDiffStatsUpdated { stats }) => break stats,
                Some(_) => continue,
                None => panic!("event stream closed before WorktreeDiffStatsUpdated"),
            }
        }
    })
    .await
    .expect("coalesced WorktreeDiffStatsUpdated arrived");

    let entry = stats
        .iter()
        .find(|s| s.thread_id == main.thread_id)
        .expect("stat for main thread");
    assert!(entry.dirty, "expected dirty=true, got {entry:?}");
    assert_eq!(entry.files_changed, 2, "1 tracked + 1 untracked: {entry:?}");
    assert_eq!(entry.insertions, 5, "2 tracked + 3 untracked lines: {entry:?}");
    assert_eq!(entry.deletions, 0, "expected 0 deletions: {entry:?}");

    // Ensure the burst coalesced into a single WorktreeDiffStatsUpdated event.
    tokio::time::sleep(Duration::from_millis(500)).await;
    while let Ok(ev) = rx.try_recv() {
        assert!(
            !matches!(ev, EngineStreamEvent::WorktreeDiffStatsUpdated { .. }),
            "expected single coalesced WorktreeDiffStatsUpdated, got extra: {ev:?}"
        );
    }

    engine.shutdown().await;
}

#[tokio::test]
async fn worktree_diff_stats_rpc_is_readonly_and_client_degrades_cleanly_on_method_not_found() {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo = init_git_repo(&temp.path().join("repo"));
    let driver = Arc::new(ScriptedDiffDriver::new(repo.clone()));
    let engine = build_engine(&repo, Arc::clone(&driver));

    let main = engine.ensure_main_thread().await.expect("ensure main");
    std::fs::write(repo.join("README.md"), "line1\nline2\n").expect("modify README");
    std::fs::write(repo.join("untracked.txt"), "u1\nu2\n").expect("write untracked");

    let status_before = run_git(&repo, &["status", "--porcelain"]);
    let staged_before = run_git(&repo, &["diff", "--cached", "--name-only"]);

    for (method, params) in [
        ("session.worktree_diff_stats", json!({})),
        (
            "worktree_diff_stats",
            json!({"thread_ids": [main.thread_id]}),
        ),
        ("session.worktree_diff_stats", Value::Null),
    ] {
        let req = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let resp_raw = dispatch_json_rpc(engine.as_ref(), &req.to_string()).await;
        let resp: Value = serde_json::from_str(&resp_raw).expect("valid json");
        let stats: Vec<WorktreeDiffStat> =
            serde_json::from_value(resp["result"].clone()).expect("WorktreeDiffStat list");
        let stat = stats
            .iter()
            .find(|s| s.thread_id == main.thread_id)
            .expect("main thread stat");
        assert!(stat.dirty);
        assert_eq!(stat.files_changed, 2);
        assert_eq!(stat.insertions, 3);
        assert_eq!(stat.deletions, 0);
    }

    let status_after = run_git(&repo, &["status", "--porcelain"]);
    let staged_after = run_git(&repo, &["diff", "--cached", "--name-only"]);
    assert_eq!(status_before, status_after, "git status must be unchanged");
    assert_eq!(staged_before, staged_after, "git index must not be mutated");

    // Verify -32601 method-not-found on UnixSocketEngineClient & EngineClientPort degrades to Ok(vec![]).
    let sock = temp.path().join("legacy_daemon.sock");
    let listener = UnixListener::bind(&sock).expect("bind unix socket");
    let server = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let (read, mut write) = stream.into_split();
                let mut lines = BufReader::new(read).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let req: Value = serde_json::from_str(&line).expect("json rpc");
                    let id = req.get("id").cloned().unwrap_or(Value::Null);
                    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                    let resp = json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": {"code": -32601, "message": format!("method not found: {method}")}
                    });
                    if write
                        .write_all(format!("{resp}\n").as_bytes())
                        .await
                        .is_err()
                        || write.flush().await.is_err()
                    {
                        break;
                    }
                }
            });
        }
    });

    let client = UnixSocketEngineClient::connect(&sock)
        .await
        .expect("connect");
    let client_stats = WorktreeUseCasePort::worktree_diff_stats(&client, None)
        .await
        .expect("-32601 must degrade cleanly on socket client");
    assert!(client_stats.is_empty());

    let port = EngineClientPort::new_with_mode_and_prefs(
        client,
        InitialSessionMode::Agent,
        Arc::new(LazyPrefsRepository::for_path(None)),
    );
    let tui_stats = TuiEnginePort::worktree_diff_stats(&port, None)
        .await
        .expect("-32601 must degrade cleanly on TuiEnginePort");
    assert!(tui_stats.is_empty());

    server.abort();
    engine.shutdown().await;
}

#[tokio::test]
async fn worktree_diff_stats_rpc_rejects_empty_or_whitespace_thread_ids_with_invalid_params() {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo = init_git_repo(&temp.path().join("repo"));
    let driver = Arc::new(ScriptedDiffDriver::new(repo.clone()));
    let engine = build_engine(&repo, Arc::clone(&driver));
    let main = engine.ensure_main_thread().await.expect("ensure main");

    for (method, bad_ids) in [
        ("session.worktree_diff_stats", json!([""])),
        ("session.worktree_diff_stats", json!(["   "])),
        ("worktree_diff_stats", json!([main.thread_id, ""])),
        ("worktree_diff_stats", json!([main.thread_id, " \t "])),
    ] {
        let req = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": method,
            "params": {"thread_ids": bad_ids},
        });
        let resp_raw = dispatch_json_rpc(engine.as_ref(), &req.to_string()).await;
        let resp: Value = serde_json::from_str(&resp_raw).expect("valid json");
        assert_eq!(
            resp["error"]["code"].as_i64(),
            Some(-32602),
            "expected -32602 for {method} with {bad_ids}, got {resp}"
        );
    }

    engine.shutdown().await;
}

#[tokio::test]
async fn sibling_threads_sharing_dirty_cwd_both_receive_worktree_diff_stats_updated() {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo = init_git_repo(&temp.path().join("repo"));
    let driver = Arc::new(ScriptedDiffDriver::new(repo.clone()));
    let engine = build_engine(&repo, Arc::clone(&driver));

    let main = engine.ensure_main_thread().await.expect("ensure main");
    let repo_str = repo.to_string_lossy().into_owned();
    let sibling = engine
        .create_root_thread_in_cwd(Some("Sibling"), Some(&repo_str))
        .await
        .expect("create sibling thread");
    let mut rx = engine.subscribe_tui_events();

    engine
        .send_turn_for_thread(&main.thread_id, "burst_write")
        .await
        .expect("burst turn");

    let stats = timeout(Duration::from_secs(3), async {
        loop {
            match rx.recv().await {
                Some(EngineStreamEvent::WorktreeDiffStatsUpdated { stats }) => break stats,
                Some(_) => continue,
                None => panic!("event stream closed before WorktreeDiffStatsUpdated"),
            }
        }
    })
    .await
    .expect("WorktreeDiffStatsUpdated arrived");

    for tid in [&main.thread_id, &sibling.thread_id] {
        let entry = stats
            .iter()
            .find(|s| &s.thread_id == tid)
            .unwrap_or_else(|| panic!("expected stat for thread {tid} in {stats:?}"));
        assert!(entry.dirty, "expected dirty=true for {tid}");
        assert_eq!(entry.files_changed, 2);
        assert_eq!(entry.insertions, 5);
        assert_eq!(entry.deletions, 0);
    }

    engine.shutdown().await;
}

#[tokio::test]
async fn thread_deleted_evicts_last_emitted_and_subsequent_turn_does_not_leak_deleted_thread() {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo = init_git_repo(&temp.path().join("repo"));
    let driver = Arc::new(ScriptedDiffDriver::new(repo.clone()));
    let engine = build_engine(&repo, Arc::clone(&driver));

    let main = engine.ensure_main_thread().await.expect("ensure main");
    let repo_str = repo.to_string_lossy().into_owned();
    let sibling = engine
        .create_root_thread_in_cwd(Some("Ephemeral"), Some(&repo_str))
        .await
        .expect("create sibling thread");
    let mut rx = engine.subscribe_tui_events();

    engine
        .send_turn_for_thread(&main.thread_id, "burst_write")
        .await
        .expect("burst turn");

    let initial_stats = timeout(Duration::from_secs(3), async {
        loop {
            match rx.recv().await {
                Some(EngineStreamEvent::WorktreeDiffStatsUpdated { stats }) => break stats,
                Some(_) => continue,
                None => panic!("event stream closed before initial WorktreeDiffStatsUpdated"),
            }
        }
    })
    .await
    .expect("initial WorktreeDiffStatsUpdated");
    assert!(initial_stats.iter().any(|s| s.thread_id == sibling.thread_id));

    engine
        .delete_thread(&sibling.thread_id)
        .await
        .expect("delete sibling thread");

    timeout(Duration::from_secs(2), async {
        loop {
            match rx.recv().await {
                Some(EngineStreamEvent::ThreadDeleted { thread_id, .. })
                    if thread_id == sibling.thread_id =>
                {
                    break
                }
                Some(_) => continue,
                None => panic!("event stream closed before ThreadDeleted"),
            }
        }
    })
    .await
    .expect("ThreadDeleted observed");

    engine
        .send_turn_for_thread(&main.thread_id, "followup_write")
        .await
        .expect("followup turn");

    let followup_stats = timeout(Duration::from_secs(3), async {
        loop {
            match rx.recv().await {
                Some(EngineStreamEvent::WorktreeDiffStatsUpdated { stats }) => break stats,
                Some(_) => continue,
                None => panic!("event stream closed before followup WorktreeDiffStatsUpdated"),
            }
        }
    })
    .await
    .expect("followup WorktreeDiffStatsUpdated");

    assert!(
        followup_stats
            .iter()
            .all(|s| s.thread_id != sibling.thread_id),
        "deleted thread must not leak into subsequent WorktreeDiffStatsUpdated: {followup_stats:?}"
    );
    let main_stat = followup_stats
        .iter()
        .find(|s| s.thread_id == main.thread_id)
        .expect("main thread stat after followup");
    assert_eq!(main_stat.insertions, 6);

    let rpc_stats = WorktreeUseCasePort::worktree_diff_stats(engine.as_ref(), None)
        .await
        .expect("worktree_diff_stats");
    assert!(rpc_stats.iter().all(|s| s.thread_id != sibling.thread_id));

    engine.shutdown().await;
}

#[tokio::test]
async fn shell_output_and_turn_cancelled_trigger_debounced_diff_stat_refresh() {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo = init_git_repo(&temp.path().join("repo"));
    let driver = Arc::new(ScriptedDiffDriver::new(repo.clone()));
    let engine = build_engine(&repo, Arc::clone(&driver));

    let main = engine.ensure_main_thread().await.expect("ensure main");
    let mut rx = engine.subscribe_tui_events();

    let shell_res = ShellUseCasePort::run_shell_command(
        engine.as_ref(),
        &main.thread_id,
        "printf 'shell_line\\n' >> README.md",
    )
    .await
    .expect("run_shell_command");
    assert_eq!(shell_res.exit_code, 0);

    let mut saw_shell_output = false;
    let shell_stats = timeout(Duration::from_secs(3), async {
        loop {
            match rx.recv().await {
                Some(EngineStreamEvent::ShellOutput { thread_id, .. })
                    if thread_id == main.thread_id =>
                {
                    saw_shell_output = true;
                }
                Some(EngineStreamEvent::WorktreeDiffStatsUpdated { stats }) if saw_shell_output => {
                    break stats;
                }
                Some(_) => continue,
                None => panic!("event stream closed during shell diff-stat test"),
            }
        }
    })
    .await
    .expect("WorktreeDiffStatsUpdated after ShellOutput");

    let shell_entry = shell_stats
        .iter()
        .find(|s| s.thread_id == main.thread_id)
        .expect("main stat after ShellOutput");
    assert!(shell_entry.dirty);
    assert_eq!(shell_entry.files_changed, 1);
    assert_eq!(shell_entry.insertions, 1);

    engine
        .send_turn_for_thread(&main.thread_id, "cancelled_write")
        .await
        .expect("cancelled turn");

    let mut saw_turn_cancelled = false;
    let cancel_stats = timeout(Duration::from_secs(3), async {
        loop {
            match rx.recv().await {
                Some(EngineStreamEvent::TurnCancelled { thread_id, .. })
                    if thread_id == main.thread_id =>
                {
                    saw_turn_cancelled = true;
                }
                Some(EngineStreamEvent::WorktreeDiffStatsUpdated { stats })
                    if saw_turn_cancelled =>
                {
                    break stats;
                }
                Some(_) => continue,
                None => panic!("event stream closed during TurnCancelled diff-stat test"),
            }
        }
    })
    .await
    .expect("WorktreeDiffStatsUpdated after TurnCancelled");

    let cancel_entry = cancel_stats
        .iter()
        .find(|s| s.thread_id == main.thread_id)
        .expect("main stat after TurnCancelled");
    assert!(cancel_entry.dirty);
    assert_eq!(cancel_entry.files_changed, 1);
    assert_eq!(cancel_entry.insertions, 2);

    engine.shutdown().await;
}
