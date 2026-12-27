use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use grein_acp::policy::PermissionPolicyPort;
use grein_acp::{
    AcpInitializeResult, AcpPermissionOption, AcpSessionCapabilities, AcpSessionInfo,
    AcpSpawnConfig, AgentDriver, AgentDriverError, AgentDriverFactory, DriverEvent,
    PermissionDecision, PolicyDecision, ToolInvocationRequest,
};
use grein_cli::bootstrap::adapter::{EngineClientPort, InitialSessionMode};
use grein_cli::bootstrap::engine_deps_for_storage;
use grein_cli::daemon::run_daemon_with_engine;
use grein_cli::engine::{
    dispatch_json_rpc, AcpBackendConfig, AgentTurnPort, EngineError, GreinEngine, InProcessEngine,
    SnapshotUseCasePort, TerminalPtyUseCasePort, ThreadUseCasePort, UnixSocketEngineClient,
    WorktreeUseCasePort,
};
use grein_core::model::{SnapshotId, ThreadId};
use grein_core::port::dto::{
    CreateSnapshotRequest, EngineStreamEvent, RestoreSnapshotRequest, RewindAndForkRequest,
    SnapshotBackend, SnapshotTrigger, DEFAULT_MAX_SNAPSHOTS_PER_THREAD,
};
use grein_core::port::outbound::SessionRepository;
use grein_core::storage::sqlite::SqliteStorage;
use grein_tui::engine_port::TuiEnginePort;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::sync::{mpsc, Notify};
use tokio::time::timeout;

static TEST_ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct EnvGuard {
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
    _lock: tokio::sync::MutexGuard<'static, ()>,
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, prev) in self.saved.drain(..) {
            match prev {
                Some(val) => std::env::set_var(key, val),
                None => std::env::remove_var(key),
            }
        }
    }
}

async fn isolate_test_env(base: &Path) -> EnvGuard {
    let lock = TEST_ENV_LOCK.lock().await;
    let vars = [
        ("GREIN_DATA_DIR", base.join("xdg-data")),
        ("GREIN_STATE_DIR", base.join("xdg-state")),
        ("GREIN_CACHE_DIR", base.join("xdg-cache")),
        ("GREIN_RUNTIME_DIR", base.join("xdg-runtime")),
        ("XDG_DATA_HOME", base.join("xdg-data-home")),
        ("XDG_STATE_HOME", base.join("xdg-state-home")),
        ("XDG_CACHE_HOME", base.join("xdg-cache-home")),
        ("XDG_RUNTIME_DIR", base.join("xdg-runtime-dir")),
    ];
    let mut saved = Vec::with_capacity(vars.len());
    for (key, dir) in vars {
        std::fs::create_dir_all(&dir).expect("create test dir");
        let canon = std::fs::canonicalize(&dir).unwrap_or(dir);
        saved.push((key, std::env::var_os(key)));
        std::env::set_var(key, &canon);
    }
    EnvGuard { saved, _lock: lock }
}

fn run_git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {:?} failed in {}: {}",
        args,
        dir.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn init_snapshot_test_repo(dir: &Path) -> PathBuf {
    std::fs::create_dir_all(dir).expect("create repo dir");
    run_git(dir, &["init"]);
    run_git(dir, &["config", "user.name", "Grein Test"]);
    run_git(dir, &["config", "user.email", "test@grein.dev"]);
    std::fs::write(dir.join(".gitignore"), "*.local\n").expect("write gitignore");
    std::fs::write(dir.join("app.txt"), "v1\n").expect("write app.txt");
    std::fs::write(dir.join("ignored.local"), "keep-me\n").expect("write ignored.local");
    run_git(dir, &["add", ".gitignore", "app.txt"]);
    run_git(dir, &["-c", "commit.gpgsign=false", "commit", "-m", "init"]);
    std::fs::canonicalize(dir).expect("canonicalize repo")
}

fn git_snapshot_refs(repo: &Path) -> Vec<String> {
    run_git(
        repo,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/grein/snapshots",
        ],
    )
    .lines()
    .map(str::trim)
    .filter(|line| !line.is_empty())
    .map(ToOwned::to_owned)
    .collect()
}

struct AllowAllPolicy;

impl PermissionPolicyPort for AllowAllPolicy {
    fn evaluate(&self, _request: &ToolInvocationRequest) -> PolicyDecision {
        PolicyDecision::Allow
    }

    fn evaluate_scoped(
        &self,
        _session_id: &grein_acp::session::SessionId,
        _thread_id: &grein_acp::session::ThreadId,
        _request: &ToolInvocationRequest,
    ) -> PolicyDecision {
        PolicyDecision::Allow
    }

    fn record_decision(
        &self,
        _session_id: &grein_acp::session::SessionId,
        _thread_id: &grein_acp::session::ThreadId,
        _request: &ToolInvocationRequest,
        _decision: PermissionDecision,
    ) {
    }
}

struct MockSnapshotDriver {
    running: AtomicBool,
    next_session_seq: AtomicU64,
    subscribers: Mutex<HashMap<String, mpsc::UnboundedSender<DriverEvent>>>,
    session_cwds: Mutex<HashMap<String, PathBuf>>,
    perm_responses: Mutex<Vec<Option<String>>>,
    perm_responded: Arc<Notify>,
}

impl MockSnapshotDriver {
    fn new() -> Self {
        Self {
            running: AtomicBool::new(true),
            next_session_seq: AtomicU64::new(1),
            subscribers: Mutex::new(HashMap::new()),
            session_cwds: Mutex::new(HashMap::new()),
            perm_responses: Mutex::new(Vec::new()),
            perm_responded: Arc::new(Notify::new()),
        }
    }

    fn emit(&self, session_id: &str, ev: DriverEvent) {
        if let Some(tx) = self
            .subscribers
            .lock()
            .expect("subscribers lock")
            .get(session_id)
        {
            let _ = tx.send(ev);
        }
    }

    fn perm_options() -> Vec<AcpPermissionOption> {
        vec![
            AcpPermissionOption {
                option_id: "allow".to_string(),
                name: "Allow".to_string(),
                kind: "allow_once".to_string(),
            },
            AcpPermissionOption {
                option_id: "deny".to_string(),
                name: "Deny".to_string(),
                kind: "reject_once".to_string(),
            },
        ]
    }

    async fn emit_tool_call_and_perm(
        &self,
        session_id: &str,
        request_id: i64,
        tool_call_id: &str,
        tool_name: &str,
        kind: &str,
        title: &str,
    ) {
        let args = json!({ "path": "app.txt" });
        self.emit(
            session_id,
            DriverEvent::ToolCall {
                session_id: session_id.to_string(),
                tool_call_id: tool_call_id.to_string(),
                name: tool_name.to_string(),
                title: title.to_string(),
                args: args.clone(),
                status: "pending".to_string(),
                kind: Some(kind.to_string()),
                claude_tool_name: None,
                raw_input: Some(args.clone()),
                parent_tool_use_id: None,
            },
        );
        self.emit_permission_and_wait(session_id, request_id, tool_call_id, tool_name, kind, args)
            .await;
    }

    async fn emit_permission_and_wait(
        &self,
        session_id: &str,
        request_id: i64,
        tool_call_id: &str,
        tool_name: &str,
        kind: &str,
        args: Value,
    ) {
        let before = self
            .perm_responses
            .lock()
            .expect("perm responses lock")
            .len();
        self.emit(
            session_id,
            DriverEvent::PermissionRequested {
                request_id: json!(request_id),
                session_id: session_id.to_string(),
                tool_call_id: tool_call_id.to_string(),
                tool_name: tool_name.to_string(),
                title: tool_name.to_string(),
                args,
                kind: Some(kind.to_string()),
                claude_tool_name: None,
                options: Self::perm_options(),
            },
        );
        timeout(Duration::from_secs(5), async {
            loop {
                if self
                    .perm_responses
                    .lock()
                    .expect("perm responses lock")
                    .len()
                    > before
                {
                    break;
                }
                self.perm_responded.notified().await;
            }
        })
        .await
        .expect("timed out waiting for permission response");
    }
}

#[async_trait]
impl AgentDriver for MockSnapshotDriver {
    fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    async fn initialize(&self) -> Result<AcpInitializeResult, AgentDriverError> {
        Ok(AcpInitializeResult {
            protocol_version: 1,
            agent_name: Some("mock-snapshot".to_string()),
            agent_version: Some("1.0".to_string()),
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
        cwd: &Path,
        _system_prompt_append: Option<&str>,
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        let seq = self.next_session_seq.fetch_add(1, Ordering::Relaxed);
        let session_id = format!("snap-sess-{seq}");
        self.session_cwds
            .lock()
            .expect("session_cwds lock")
            .insert(session_id.clone(), cwd.to_path_buf());
        Ok(AcpSessionInfo {
            session_id,
            ..AcpSessionInfo::default()
        })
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

    async fn submit_prompt(&self, session_id: &str, prompt: &str) -> Result<(), AgentDriverError> {
        let cwd = self
            .session_cwds
            .lock()
            .expect("session_cwds lock")
            .get(session_id)
            .cloned()
            .ok_or_else(|| AgentDriverError::Protocol(format!("unknown session {session_id}")))?;

        if prompt == "turn-1" {
            self.emit_tool_call_and_perm(
                session_id,
                1,
                "read-1",
                "read_file",
                "read",
                "Read app.txt",
            )
            .await;
            self.emit_tool_call_and_perm(session_id, 2, "edit-1", "write_file", "edit", "Write v2")
                .await;
            std::fs::write(cwd.join("app.txt"), "v2\n").expect("write v2");
            self.emit_tool_call_and_perm(session_id, 3, "edit-2", "write_file", "edit", "Write v3")
                .await;
            std::fs::write(cwd.join("app.txt"), "v3\n").expect("write v3");
            std::fs::write(cwd.join("untracked_new.txt"), "added-in-turn1\n")
                .expect("write untracked_new");
            self.emit(
                session_id,
                DriverEvent::StreamChunk {
                    session_id: session_id.to_string(),
                    text: "done turn 1".to_string(),
                    parent_tool_use_id: None,
                },
            );
        } else {
            std::fs::write(cwd.join("app.txt"), "v4\n").expect("write v4");
            self.emit(
                session_id,
                DriverEvent::StreamChunk {
                    session_id: session_id.to_string(),
                    text: format!("done {prompt}"),
                    parent_tool_use_id: None,
                },
            );
        }

        self.emit(
            session_id,
            DriverEvent::PromptCompleted {
                session_id: session_id.to_string(),
                stop_reason: "end_turn".to_string(),
                usage: None,
            },
        );
        Ok(())
    }

    async fn respond_permission(
        &self,
        _request_id: serde_json::Value,
        option_id: Option<&str>,
    ) -> Result<(), AgentDriverError> {
        self.perm_responses
            .lock()
            .expect("perm responses lock")
            .push(option_id.map(str::to_string));
        self.perm_responded.notify_waiters();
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
            .expect("subscribers lock")
            .insert(session_id.to_string(), tx);
        rx
    }

    async fn shutdown(&self) -> Result<(), AgentDriverError> {
        self.running.store(false, Ordering::SeqCst);
        Ok(())
    }
}

struct MockSnapshotDriverFactory {
    driver: Arc<MockSnapshotDriver>,
}

#[async_trait]
impl AgentDriverFactory for MockSnapshotDriverFactory {
    async fn spawn(
        &self,
        _config: &AcpSpawnConfig,
    ) -> Result<Arc<dyn AgentDriver>, AgentDriverError> {
        Ok(Arc::clone(&self.driver) as Arc<dyn AgentDriver>)
    }
}

fn build_mock_engine(repo: &Path) -> (Arc<SqliteStorage>, InProcessEngine) {
    let storage = Arc::new(SqliteStorage::in_memory().expect("sqlite in_memory"));
    let mut deps = engine_deps_for_storage(
        Arc::clone(&storage) as Arc<dyn SessionRepository>,
        repo.to_path_buf(),
        Some(AcpBackendConfig {
            command: "mock-snapshot-agent".to_string(),
            args: Vec::new(),
            auth_method: None,
            cwd: repo.to_path_buf(),
        }),
    );
    deps.agent_factory = Arc::new(MockSnapshotDriverFactory {
        driver: Arc::new(MockSnapshotDriver::new()),
    });
    deps.policy = Some(Arc::new(AllowAllPolicy));
    let engine = InProcessEngine::with_dependencies(deps).expect("create InProcessEngine");
    (storage, engine)
}

async fn wait_for_turn_completed(
    rx: &mut mpsc::Receiver<EngineStreamEvent>,
    thread_id: &str,
) -> Vec<EngineStreamEvent> {
    let mut events = Vec::new();
    timeout(Duration::from_secs(5), async {
        while let Some(ev) = rx.recv().await {
            let done = matches!(
                &ev,
                EngineStreamEvent::TurnCompleted { thread_id: tid, .. } if tid == thread_id
            );
            events.push(ev);
            if done {
                break;
            }
        }
    })
    .await
    .expect("timed out waiting for TurnCompleted");
    events
}

#[tokio::test]
async fn auto_turn_start_pre_edit_dedup_and_manual_pinned_snapshot() {
    let temp = tempfile::tempdir().expect("tempdir");
    let _env = isolate_test_env(temp.path()).await;
    let repo = init_snapshot_test_repo(&temp.path().join("repo"));
    let (_storage, engine) = build_mock_engine(&repo);
    let mut rx = engine.subscribe_tui_events();

    let main = engine.ensure_main_thread().await.expect("ensure main");
    let pre_turn_leaf = main.active_leaf_id.clone();

    let _turn = engine
        .send_turn_for_thread(&main.thread_id, "turn-1")
        .await
        .expect("send turn-1");
    let events = wait_for_turn_completed(&mut rx, &main.thread_id).await;

    let created_events: Vec<_> = events
        .iter()
        .filter_map(|ev| match ev {
            EngineStreamEvent::SnapshotCreated { snapshot } => Some(snapshot.as_ref()),
            _ => None,
        })
        .collect();
    assert_eq!(
        created_events.len(),
        2,
        "expected TurnStart + single PreEdit (edit-1 deduped, read-1 skipped), got: {created_events:?}"
    );

    let snapshots = engine
        .list_snapshots(Some(&main.thread_id))
        .await
        .expect("list snapshots");
    assert_eq!(snapshots.len(), 2);

    let turn_start = snapshots
        .iter()
        .find(|s| s.trigger == SnapshotTrigger::TurnStart)
        .expect("TurnStart snapshot");
    assert_eq!(
        turn_start.node_id.map(|n| n.0.to_string()).as_deref(),
        Some(pre_turn_leaf.as_str())
    );
    let turn_user_node_id = events
        .iter()
        .find_map(|ev| match ev {
            EngineStreamEvent::UserTurnStarted { user_node_id, .. } => Some(user_node_id.clone()),
            _ => None,
        })
        .expect("UserTurnStarted emitted");
    assert_eq!(
        turn_start.turn_id.as_deref(),
        Some(turn_user_node_id.as_str())
    );
    assert_eq!(turn_start.backend, SnapshotBackend::GitTree);
    assert!(!turn_start.pinned);

    let pre_edit = snapshots
        .iter()
        .find(|s| s.trigger == SnapshotTrigger::PreEdit)
        .expect("PreEdit snapshot");
    assert_eq!(pre_edit.tool_call_id.as_deref(), Some("edit-2"));
    assert_eq!(pre_edit.tool_name.as_deref(), Some("write_file"));
    assert_ne!(pre_edit.tree_oid, turn_start.tree_oid);
    assert!(!snapshots
        .iter()
        .any(|s| s.tool_call_id.as_deref() == Some("read-1")));
    assert!(!snapshots
        .iter()
        .any(|s| s.tool_call_id.as_deref() == Some("edit-1")));

    // Manual snapshots must always capture and persist, even when tree_oid matches previous manual snapshot.
    let tid: ThreadId = serde_json::from_value(json!(&main.thread_id)).expect("parse tid");
    let manual_1 = engine
        .create_snapshot(CreateSnapshotRequest {
            thread_id: tid,
            label: Some("v3 checkpoint".to_string()),
            pinned: true,
        })
        .await
        .expect("create manual_1");
    let manual_2 = engine
        .create_snapshot(CreateSnapshotRequest {
            thread_id: tid,
            label: Some("v3 duplicate checkpoint".to_string()),
            pinned: false,
        })
        .await
        .expect("create manual_2");
    assert_eq!(manual_1.trigger, SnapshotTrigger::Manual);
    assert!(manual_1.pinned);
    assert_eq!(manual_1.label.as_deref(), Some("v3 checkpoint"));
    assert_eq!(manual_1.tree_oid, manual_2.tree_oid);

    let all_snaps = engine
        .list_snapshots(Some(&main.thread_id))
        .await
        .expect("list all snapshots");
    assert_eq!(all_snaps.len(), 4);
    assert_eq!(git_snapshot_refs(&repo).len(), 4);
}

#[tokio::test]
async fn snapshot_diff_rewind_and_fork_and_restore_with_conversation_and_gitignore() {
    let temp = tempfile::tempdir().expect("tempdir");
    let _env = isolate_test_env(temp.path()).await;
    let repo = init_snapshot_test_repo(&temp.path().join("repo"));
    let (storage, engine) = build_mock_engine(&repo);
    let mut rx = engine.subscribe_tui_events();

    let main = engine.ensure_main_thread().await.expect("ensure main");
    engine
        .send_turn_for_thread(&main.thread_id, "turn-1")
        .await
        .expect("send turn-1");
    let _ = wait_for_turn_completed(&mut rx, &main.thread_id).await;

    let snapshots = engine
        .list_snapshots(Some(&main.thread_id))
        .await
        .expect("list snapshots");
    let turn_start = snapshots
        .iter()
        .find(|s| s.trigger == SnapshotTrigger::TurnStart)
        .expect("TurnStart");
    let pre_edit = snapshots
        .iter()
        .find(|s| s.trigger == SnapshotTrigger::PreEdit)
        .expect("PreEdit");

    // Diff between TurnStart (v1) and PreEdit (v2).
    let pair_diff = engine
        .snapshot_diff(&turn_start.id, Some(&pre_edit.id))
        .await
        .expect("pair diff");
    assert_eq!(pair_diff.files_changed, 1);
    assert!(pair_diff.diff_text.contains("-v1"));
    assert!(pair_diff.diff_text.contains("+v2"));

    // Diff between PreEdit (v2) and live worktree (v3 + untracked_new.txt).
    let live_diff = engine
        .snapshot_diff(&pre_edit.id, None)
        .await
        .expect("live diff");
    assert!(live_diff.files_changed >= 2);
    assert!(live_diff.diff_text.contains("+v3"));
    assert!(live_diff.diff_text.contains("untracked_new.txt"));

    // Rewind and fork creates a branch worktree checked out at v2 without touching main repo files.
    let forked = engine
        .rewind_and_fork_snapshot(RewindAndForkRequest {
            snapshot_id: pre_edit.id,
            title: Some("From v2".to_string()),
        })
        .await
        .expect("rewind_and_fork_snapshot");
    assert_eq!(forked.title, "From v2");
    assert!(forked
        .branch_name
        .as_deref()
        .is_some_and(|b| b.starts_with("grein/snap-")));
    let child_wt = PathBuf::from(&forked.worktree_path);
    assert_eq!(
        std::fs::read_to_string(child_wt.join("app.txt")).expect("read forked app.txt"),
        "v2\n"
    );
    assert!(!child_wt.join("untracked_new.txt").exists());
    assert_eq!(
        std::fs::read_to_string(repo.join("app.txt")).expect("main repo unchanged"),
        "v3\n"
    );

    // Run turn-2 on main so transcript advances and app.txt becomes v4.
    engine
        .send_turn_for_thread(&main.thread_id, "turn-2")
        .await
        .expect("send turn-2");
    let _ = wait_for_turn_completed(&mut rx, &main.thread_id).await;
    assert_eq!(
        std::fs::read_to_string(repo.join("app.txt")).expect("read v4"),
        "v4\n"
    );

    let transcript_before = engine
        .get_thread_transcript(&main.thread_id)
        .await
        .expect("transcript before restore");
    assert!(
        transcript_before.iter().any(|e| e.content == "turn-2"),
        "expected turn-2 in transcript before restore"
    );

    // Invalid DAG ancestry check: child branch cannot restore a snapshot whose node is outside its ancestry?
    // Actually forked child was anchored at pre_edit.node_id, so restoring a main snapshot AFTER pre_edit
    // into main with a snapshot belonging to an unrelated branch must fail DAG validation.
    let main_after_turn2 = engine
        .create_snapshot(CreateSnapshotRequest {
            thread_id: serde_json::from_value(json!(&main.thread_id)).expect("main tid"),
            label: Some("after turn 2".to_string()),
            pinned: false,
        })
        .await
        .expect("snapshot after turn 2");
    // Re-key a copy of main_after_turn2 onto the child branch with main_after_turn2's node_id
    // (which is a sibling descendant not in child's trunk unless anchored, or vice versa).
    let child_tid: ThreadId = forked.thread_id;
    let mut bad_snap = main_after_turn2.clone();
    bad_snap.id = SnapshotId::new_v7();
    bad_snap.thread_id = child_tid;
    // turn_start.node_id is strictly above forked.parent_node_id (pre_edit.node_id),
    // so restoring child's conversation to it must fail DAG ancestry validation.
    bad_snap.node_id = turn_start.node_id;
    let _ = storage;
    storage.insert_snapshot(&bad_snap).expect("insert bad snap");
    let dag_err = engine
        .restore_snapshot(RestoreSnapshotRequest {
            snapshot_id: bad_snap.id,
            restore_conversation: true,
        })
        .await
        .expect_err("restoring non-ancestor node_id must fail DAG validation");
    assert!(matches!(dag_err, EngineError::InvalidParams(_)));

    // Restore PreEdit (v2) with restore_conversation = true.
    let restored = engine
        .restore_snapshot(RestoreSnapshotRequest {
            snapshot_id: pre_edit.id,
            restore_conversation: true,
        })
        .await
        .expect("restore_snapshot");
    let safety = restored
        .safety_snapshot
        .as_ref()
        .expect("PreRestore safety snapshot");
    assert_eq!(safety.trigger, SnapshotTrigger::PreRestore);
    assert!(!safety.pinned);
    assert!(restored.conversation_restored);
    assert_eq!(
        std::fs::read_to_string(repo.join("app.txt")).expect("restored app.txt"),
        "v2\n"
    );
    assert!(!repo.join("untracked_new.txt").exists());
    assert_eq!(
        std::fs::read_to_string(repo.join("ignored.local")).expect("gitignore preserved"),
        "keep-me\n"
    );

    let transcript_after = engine
        .get_thread_transcript(&main.thread_id)
        .await
        .expect("transcript after restore");
    assert!(
        !transcript_after.iter().any(|e| e.content == "turn-2"),
        "turn-2 must be rewound from active leaf transcript"
    );

    let mut streamed = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        streamed.push(ev);
    }
    assert!(streamed.iter().any(|ev| matches!(
        ev,
        EngineStreamEvent::ThreadTranscriptUpdated { thread_id, .. } if thread_id == &main.thread_id
    )));
    assert!(streamed.iter().any(|ev| matches!(
        ev,
        EngineStreamEvent::SnapshotCreated { snapshot } if snapshot.id == safety.id
    )));
}

#[tokio::test]
async fn retention_pruning_and_thread_delete_cleanup() {
    let temp = tempfile::tempdir().expect("tempdir");
    let _env = isolate_test_env(temp.path()).await;
    let repo = init_snapshot_test_repo(&temp.path().join("repo"));
    let (_storage, engine) = build_mock_engine(&repo);
    let mut rx = engine.subscribe_tui_events();

    let _main = engine.ensure_main_thread().await.expect("ensure main");
    let child = engine
        .fork_thread_with_title(None, Some("Retention Thread"))
        .await
        .expect("fork child");
    let child_tid: ThreadId =
        serde_json::from_value(json!(&child.thread_id)).expect("parse child tid");

    let pinned = engine
        .create_snapshot(CreateSnapshotRequest {
            thread_id: child_tid,
            label: Some("pinned keeper".to_string()),
            pinned: true,
        })
        .await
        .expect("create pinned");

    let mut unpinned_ids = Vec::new();
    let total_unpinned = DEFAULT_MAX_SNAPSHOTS_PER_THREAD + 3;
    for i in 0..total_unpinned {
        std::fs::write(repo.join("app.txt"), format!("iter-{i}\n")).expect("write iter");
        let snap = engine
            .create_snapshot(CreateSnapshotRequest {
                thread_id: child_tid,
                label: Some(format!("unpinned-{i}")),
                pinned: false,
            })
            .await
            .expect("create unpinned");
        unpinned_ids.push(snap.id);
    }

    let kept = engine
        .list_snapshots(Some(&child.thread_id))
        .await
        .expect("list child snapshots");
    assert_eq!(kept.len(), DEFAULT_MAX_SNAPSHOTS_PER_THREAD + 1);
    assert!(kept.iter().any(|s| s.id == pinned.id));
    for pruned_id in &unpinned_ids[..3] {
        assert!(!kept.iter().any(|s| s.id == *pruned_id));
    }

    let refs_after_prune = git_snapshot_refs(&repo);
    assert_eq!(refs_after_prune.len(), DEFAULT_MAX_SNAPSHOTS_PER_THREAD + 1);
    for pruned_id in &unpinned_ids[..3] {
        let expected_ref = format!("refs/grein/snapshots/{}", pruned_id.0);
        assert!(!refs_after_prune.contains(&expected_ref));
    }

    let mut saw_pruned_event = false;
    while let Ok(ev) = rx.try_recv() {
        if let EngineStreamEvent::SnapshotPruned {
            thread_id,
            snapshot_ids,
        } = ev
        {
            if thread_id == child.thread_id && !snapshot_ids.is_empty() {
                saw_pruned_event = true;
            }
        }
    }
    assert!(saw_pruned_event, "expected SnapshotPruned stream event");

    engine
        .delete_thread(&child.thread_id)
        .await
        .expect("delete child thread");
    assert!(engine
        .list_snapshots(Some(&child.thread_id))
        .await
        .expect("list after delete")
        .is_empty());
    assert!(
        git_snapshot_refs(&repo).is_empty(),
        "deleting thread must remove all backing snapshot git refs"
    );
}

#[tokio::test]
async fn json_rpc_roundtrip_and_stale_daemon_fallback() {
    let temp = tempfile::tempdir().expect("tempdir");
    let _env = isolate_test_env(temp.path()).await;
    let repo = init_snapshot_test_repo(&temp.path().join("repo"));
    let (_storage, engine) = build_mock_engine(&repo);
    let main = engine.ensure_main_thread().await.expect("ensure main");

    async fn rpc_call(engine: &InProcessEngine, id: i64, method: &str, params: Value) -> Value {
        let req = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let raw = dispatch_json_rpc(engine, &req.to_string()).await;
        serde_json::from_str(&raw).expect("decode rpc response")
    }

    let created_val = rpc_call(
        &engine,
        1,
        "create_snapshot",
        json!({ "thread_id": main.thread_id, "label": "rpc-checkpoint", "pinned": true }),
    )
    .await;
    let snap_id = created_val["result"]["id"]
        .as_str()
        .expect("snapshot id")
        .to_string();

    let listed_val = rpc_call(
        &engine,
        2,
        "session.list_snapshots",
        json!({ "thread_id": main.thread_id }),
    )
    .await;
    assert_eq!(listed_val["result"].as_array().map(Vec::len), Some(1));

    std::fs::write(repo.join("app.txt"), "rpc-dirty\n").expect("mutate app.txt");
    let diff_val = rpc_call(
        &engine,
        3,
        "session.snapshot_diff",
        json!({ "snapshot_id": snap_id }),
    )
    .await;
    assert!(diff_val["result"]["diff_text"]
        .as_str()
        .is_some_and(|t| t.contains("+rpc-dirty")));

    let restore_val = rpc_call(
        &engine,
        4,
        "session.restore_snapshot",
        json!({ "snapshot_id": snap_id, "restore_conversation": false }),
    )
    .await;
    assert_eq!(restore_val["result"]["files_restored"].as_u64(), Some(1));

    let fork_val = rpc_call(
        &engine,
        5,
        "session.rewind_and_fork_snapshot",
        json!({ "snapshot_id": snap_id, "title": "RPC Fork" }),
    )
    .await;
    assert_eq!(fork_val["result"]["title"].as_str(), Some("RPC Fork"));

    // 2. UnixSocketEngineClient against live daemon roundtrip.
    let sock_path = temp.path().join("daemon.sock");
    let daemon_engine: Arc<dyn GreinEngine> = Arc::new(engine);
    let sock_clone = sock_path.clone();
    let server = tokio::spawn(async move {
        let _ = run_daemon_with_engine(sock_clone, daemon_engine).await;
    });
    for _ in 0..50 {
        if sock_path.exists() && tokio::net::UnixStream::connect(&sock_path).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let client = UnixSocketEngineClient::connect(&sock_path)
        .await
        .expect("connect socket client");
    let via_sock = client
        .list_snapshots(Some(&main.thread_id))
        .await
        .expect("socket list_snapshots");
    assert!(via_sock.len() >= 2);
    server.abort();
    let _ = server.await;

    // 3. Stale -32601 fallback returns empty Vec cleanly for list_snapshots.
    let stale_sock = temp.path().join("stale.sock");
    let listener = UnixListener::bind(&stale_sock).expect("bind stale sock");
    let stale_server = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let (read, mut write) = stream.into_split();
                let mut lines = BufReader::new(read).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let req: Value = serde_json::from_str(&line).expect("json");
                    let id = req.get("id").cloned().unwrap_or(Value::Null);
                    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                    let out = if method == "session.ping" {
                        json!({"jsonrpc":"2.0","id":id,"result":{"pong":true}})
                    } else {
                        json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":format!("method not found: {method}")}})
                    };
                    let _ = write.write_all(format!("{out}\n").as_bytes()).await;
                    let _ = write.flush().await;
                }
            });
        }
    });

    let stale_client = UnixSocketEngineClient::connect(&stale_sock)
        .await
        .expect("connect stale client");
    assert!(stale_client
        .list_snapshots(None)
        .await
        .expect("stale list_snapshots falls back to empty")
        .is_empty());

    let tui_port = EngineClientPort::new_with_mode(stale_client, InitialSessionMode::Agent);
    assert!(tui_port
        .list_snapshots(None)
        .await
        .expect("TuiEnginePort stale list_snapshots falls back to empty")
        .is_empty());

    stale_server.abort();
    let _ = stale_server.await;
}

#[tokio::test]
async fn moved_cwd_restore_rejected_and_terminal_fork_rejected_and_same_cwd_concurrent_restore() {
    let temp = tempfile::tempdir().expect("tempdir");
    let _env = isolate_test_env(temp.path()).await;
    let repo_a = init_snapshot_test_repo(&temp.path().join("repo-a"));
    let repo_b = init_snapshot_test_repo(&temp.path().join("repo-b"));
    let (_storage, engine) = build_mock_engine(&repo_a);

    let main = engine.ensure_main_thread().await.expect("ensure main");
    let sibling = engine
        .fork_thread_with_title(Some(&main.thread_id), Some("Same CWD Sibling"))
        .await
        .expect("fork sibling");
    let main_tid: ThreadId =
        serde_json::from_value(json!(&main.thread_id)).expect("parse main tid");
    let sibling_tid: ThreadId =
        serde_json::from_value(json!(&sibling.thread_id)).expect("parse sibling tid");

    let snap_main = engine
        .create_snapshot(CreateSnapshotRequest {
            thread_id: main_tid,
            label: Some("main snap".to_string()),
            pinned: false,
        })
        .await
        .expect("create main snap");
    std::fs::write(repo_a.join("app.txt"), "between-snaps\n").expect("write between");
    let snap_sibling = engine
        .create_snapshot(CreateSnapshotRequest {
            thread_id: sibling_tid,
            label: Some("sibling snap".to_string()),
            pinned: false,
        })
        .await
        .expect("create sibling snap");

    // Concurrent restores on threads sharing the same cwd serialize cleanly without deadlock.
    let (res_a, res_b) = tokio::join!(
        engine.restore_snapshot(RestoreSnapshotRequest {
            snapshot_id: snap_main.id,
            restore_conversation: false,
        }),
        engine.restore_snapshot(RestoreSnapshotRequest {
            snapshot_id: snap_sibling.id,
            restore_conversation: false,
        }),
    );
    res_a.expect("concurrent restore main");
    res_b.expect("concurrent restore sibling");

    // Terminal thread snapshots cannot be rewind-and-forked into agent branches.
    let term = engine
        .create_terminal(Some(&main.thread_id), Some("Term"), None, 24, 80)
        .await
        .expect("create terminal");
    let term_tid: ThreadId =
        serde_json::from_value(json!(&term.thread_id)).expect("parse term tid");
    let term_snap = engine
        .create_snapshot(CreateSnapshotRequest {
            thread_id: term_tid,
            label: Some("term snap".to_string()),
            pinned: false,
        })
        .await
        .expect("create terminal snap");
    let term_fork_err = engine
        .rewind_and_fork_snapshot(RewindAndForkRequest {
            snapshot_id: term_snap.id,
            title: Some("Bad Term Fork".to_string()),
        })
        .await
        .expect_err("rewind_and_fork_snapshot must reject Terminal thread");
    assert!(matches!(term_fork_err, EngineError::InvalidParams(_)));

    // Moving a thread's cwd to a different workspace must reject restoring an earlier snapshot.
    engine
        .set_thread_cwd(&main.thread_id, repo_b.to_str().expect("repo_b utf8"))
        .await
        .expect("move main cwd to repo_b");
    std::fs::write(repo_b.join("app.txt"), "repo-b-live\n").expect("mutate repo_b");
    let moved_err = engine
        .restore_snapshot(RestoreSnapshotRequest {
            snapshot_id: snap_main.id,
            restore_conversation: false,
        })
        .await
        .expect_err("restoring snapshot after moving cwd to another workspace must fail");
    assert!(matches!(moved_err, EngineError::InvalidParams(_)));
    assert_eq!(
        std::fs::read_to_string(repo_b.join("app.txt")).expect("read repo_b"),
        "repo-b-live\n"
    );
}

#[tokio::test]
async fn set_snapshot_pinned_rpc_socket_tui_and_prune_protection() {
    let temp = tempfile::tempdir().expect("tempdir");
    let _env = isolate_test_env(temp.path()).await;
    let repo = init_snapshot_test_repo(&temp.path().join("repo"));
    let (_storage, engine) = build_mock_engine(&repo);

    let main = engine.ensure_main_thread().await.expect("ensure main");
    let main_tid: ThreadId = serde_json::from_value(json!(&main.thread_id)).expect("parse tid");

    // Missing snapshot returns false.
    assert!(!engine
        .set_snapshot_pinned(SnapshotId::new_v7(), true)
        .await
        .expect("pin missing snapshot"));

    // Create an unpinned snapshot, then pin it via RPC before hitting retention limit.
    let first = engine
        .create_snapshot(CreateSnapshotRequest {
            thread_id: main_tid,
            label: Some("initially-unpinned".to_string()),
            pinned: false,
        })
        .await
        .expect("create first");
    assert!(!first.pinned);

    let pin_rpc_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "snapshots.pin",
        "params": { "snapshot_id": first.id, "pinned": true }
    });
    let pin_rpc_raw = dispatch_json_rpc(&engine, &pin_rpc_req.to_string()).await;
    let pin_rpc_val: Value = serde_json::from_str(&pin_rpc_raw).expect("decode pin rpc");
    assert_eq!(pin_rpc_val["result"]["pinned"], Value::Bool(true));

    // Create enough unpinned snapshots to trigger pruning; `first` must be protected.
    let mut later_unpinned = Vec::new();
    for i in 0..(DEFAULT_MAX_SNAPSHOTS_PER_THREAD + 2) {
        std::fs::write(repo.join("app.txt"), format!("pin-iter-{i}\n")).expect("write iter");
        let snap = engine
            .create_snapshot(CreateSnapshotRequest {
                thread_id: main_tid,
                label: Some(format!("unpinned-{i}")),
                pinned: false,
            })
            .await
            .expect("create unpinned");
        later_unpinned.push(snap.id);
    }

    let kept = engine
        .list_snapshots(Some(&main.thread_id))
        .await
        .expect("list after prune");
    let first_kept = kept
        .iter()
        .find(|s| s.id == first.id)
        .expect("pinned snapshot must survive pruning");
    assert!(first_kept.pinned);
    assert!(!kept.iter().any(|s| s.id == later_unpinned[0]));

    // Exercise UnixSocketEngineClient + TuiEnginePort::set_snapshot_pinned roundtrip.
    let sock_path = temp.path().join("pin-daemon.sock");
    let daemon_engine: Arc<dyn GreinEngine> = Arc::new(engine);
    let sock_clone = sock_path.clone();
    let server = tokio::spawn(async move {
        let _ = run_daemon_with_engine(sock_clone, daemon_engine).await;
    });
    for _ in 0..50 {
        if sock_path.exists() && tokio::net::UnixStream::connect(&sock_path).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let client = UnixSocketEngineClient::connect(&sock_path)
        .await
        .expect("connect socket client");
    assert!(client
        .set_snapshot_pinned(first.id, false)
        .await
        .expect("socket unpin"));
    let after_unpin = client
        .list_snapshots(Some(&main.thread_id))
        .await
        .expect("list after socket unpin");
    assert!(after_unpin
        .iter()
        .find(|s| s.id == first.id)
        .is_some_and(|s| !s.pinned));

    let tui_port = EngineClientPort::new_with_mode(client, InitialSessionMode::Agent);
    let mut tui_rx = tui_port.subscribe_events().await.expect("subscribe tui");
    assert!(tui_port
        .set_snapshot_pinned(&first.id, true)
        .await
        .expect("TuiEnginePort pin"));
    let mut saw_pinned_event = false;
    while let Ok(Some(ev)) = timeout(Duration::from_millis(100), tui_rx.recv()).await {
        if let EngineStreamEvent::SnapshotCreated { snapshot } = ev {
            if snapshot.id == first.id && snapshot.pinned {
                saw_pinned_event = true;
                break;
            }
        }
    }
    assert!(
        saw_pinned_event,
        "expected SnapshotCreated with pinned=true"
    );

    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn snapshot_diff_live_unix_socket_and_tui_port_roundtrip() {
    let temp = tempfile::tempdir().expect("tempdir");
    let _env = isolate_test_env(temp.path()).await;
    let repo = init_snapshot_test_repo(&temp.path().join("repo"));
    let (_storage, engine) = build_mock_engine(&repo);

    let main = engine.ensure_main_thread().await.expect("ensure main");
    let main_tid: ThreadId = serde_json::from_value(json!(&main.thread_id)).expect("parse tid");

    let snap_a = engine
        .create_snapshot(CreateSnapshotRequest {
            thread_id: main_tid,
            label: Some("v1".to_string()),
            pinned: false,
        })
        .await
        .expect("create snap_a");
    std::fs::write(repo.join("app.txt"), "v2\n").expect("write v2");
    let snap_b = engine
        .create_snapshot(CreateSnapshotRequest {
            thread_id: main_tid,
            label: Some("v2".to_string()),
            pinned: false,
        })
        .await
        .expect("create snap_b");
    std::fs::write(repo.join("app.txt"), "v3\n").expect("write v3");
    std::fs::write(repo.join("live.txt"), "live-only\n").expect("write live.txt");

    let sock_path = temp.path().join("diff-daemon.sock");
    let daemon_engine: Arc<dyn GreinEngine> = Arc::new(engine);
    let sock_clone = sock_path.clone();
    let server = tokio::spawn(async move {
        let _ = run_daemon_with_engine(sock_clone, daemon_engine).await;
    });
    for _ in 0..50 {
        if sock_path.exists() && tokio::net::UnixStream::connect(&sock_path).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let client = UnixSocketEngineClient::connect(&sock_path)
        .await
        .expect("connect socket client");
    let sock_pair = client
        .snapshot_diff(&snap_a.id, Some(&snap_b.id))
        .await
        .expect("socket snapshot_diff pair");
    assert_eq!(sock_pair.snapshot_id, snap_a.id);
    assert_eq!(sock_pair.compare_to_snapshot_id, Some(snap_b.id));
    assert_eq!(sock_pair.files_changed, 1);
    assert!(sock_pair.diff_text.contains("-v1"));
    assert!(sock_pair.diff_text.contains("+v2"));

    let sock_live = client
        .snapshot_diff(&snap_b.id, None)
        .await
        .expect("socket snapshot_diff live");
    assert_eq!(sock_live.snapshot_id, snap_b.id);
    assert_eq!(sock_live.compare_to_snapshot_id, None);
    assert_eq!(sock_live.files_changed, 2);
    assert!(sock_live.diff_text.contains("-v2"));
    assert!(sock_live.diff_text.contains("+v3"));
    assert!(sock_live.diff_text.contains("live.txt"));

    let tui_port = EngineClientPort::new_with_mode(client, InitialSessionMode::Agent);
    let tui_pair = tui_port
        .snapshot_diff(&snap_a.id, Some(&snap_b.id))
        .await
        .expect("EngineClientPort snapshot_diff pair");
    assert_eq!(tui_pair.files_changed, 1);
    assert!(tui_pair.diff_text.contains("-v1"));
    assert!(tui_pair.diff_text.contains("+v2"));

    let tui_live = tui_port
        .snapshot_diff(&snap_b.id, None)
        .await
        .expect("EngineClientPort snapshot_diff live");
    assert_eq!(tui_live.files_changed, 2);
    assert!(tui_live.diff_text.contains("-v2"));
    assert!(tui_live.diff_text.contains("+v3"));
    assert!(tui_live.diff_text.contains("live.txt"));

    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn snapshot_diff_after_switching_to_isolated_worktree_uses_active_worktree() {
    let temp = tempfile::tempdir().expect("tempdir");
    let _env = isolate_test_env(temp.path()).await;
    let repo = init_snapshot_test_repo(&temp.path().join("repo"));
    let (_storage, engine) = build_mock_engine(&repo);

    let main = engine.ensure_main_thread().await.expect("ensure main");
    let main_tid: ThreadId = serde_json::from_value(json!(&main.thread_id)).expect("parse tid");

    let snap_on_primary = engine
        .create_snapshot(CreateSnapshotRequest {
            thread_id: main_tid,
            label: Some("primary-baseline".to_string()),
            pinned: false,
        })
        .await
        .expect("create snapshot on primary");

    let wt_str = engine
        .ensure_thread_worktree(&main.thread_id)
        .await
        .expect("switch thread to isolated worktree");
    let wt_path = PathBuf::from(&wt_str);
    assert_ne!(wt_path, repo);

    std::fs::write(wt_path.join("app.txt"), "worktree-edit\n").expect("edit isolated worktree");

    let diff = engine
        .snapshot_diff(&snap_on_primary.id, None)
        .await
        .expect("snapshot_diff against active isolated worktree");
    assert_eq!(diff.files_changed, 1);
    assert!(diff.diff_text.contains("-v1"));
    assert!(diff.diff_text.contains("+worktree-edit"));
    assert_eq!(
        std::fs::read_to_string(repo.join("app.txt")).expect("read primary app.txt"),
        "v1\n"
    );
}

#[tokio::test]
async fn snapshot_diff_after_set_thread_cwd_falls_back_and_rejects_cross_workspace() {
    let temp = tempfile::tempdir().expect("tempdir");
    let _env = isolate_test_env(temp.path()).await;
    let repo = init_snapshot_test_repo(&temp.path().join("repo"));
    let other_dir = temp.path().join("other-nongit");
    std::fs::create_dir_all(&other_dir).expect("mkdir other-nongit");
    std::fs::write(other_dir.join("unrelated.txt"), "noise\n").expect("write unrelated");

    let (storage, engine) = build_mock_engine(&repo);
    let main = engine.ensure_main_thread().await.expect("ensure main");
    let main_tid: ThreadId = serde_json::from_value(json!(&main.thread_id)).expect("parse tid");

    let snap = engine
        .create_snapshot(CreateSnapshotRequest {
            thread_id: main_tid,
            label: Some("repo-snap".to_string()),
            pinned: false,
        })
        .await
        .expect("create snap in repo");

    std::fs::write(repo.join("app.txt"), "repo-edit\n").expect("edit repo");
    storage
        .update_thread_cwd(&main_tid, Some(&other_dir.to_string_lossy()))
        .expect("move thread cwd to non-git dir");

    let diff = engine
        .snapshot_diff(&snap.id, None)
        .await
        .expect("snapshot_diff must fall back to snapshot anchor dir");
    assert_eq!(diff.files_changed, 1);
    assert!(diff.diff_text.contains("-v1"));
    assert!(diff.diff_text.contains("+repo-edit"));

    let (_other_storage, other_engine) = build_mock_engine(&other_dir);
    let other_main = other_engine
        .ensure_main_thread()
        .await
        .expect("ensure other main");
    let other_tid: ThreadId =
        serde_json::from_value(json!(&other_main.thread_id)).expect("parse other tid");
    let mut other_snap = other_engine
        .create_snapshot(CreateSnapshotRequest {
            thread_id: other_tid,
            label: Some("other-snap".to_string()),
            pinned: false,
        })
        .await
        .expect("create other snap");
    other_snap.thread_id = main_tid;
    storage
        .insert_snapshot(&other_snap)
        .expect("insert cross-workspace snap");

    let err = engine
        .snapshot_diff(&snap.id, Some(&other_snap.id))
        .await
        .expect_err("cross-workspace snapshot_diff must fail");
    assert!(
        matches!(err, EngineError::InvalidParams(_)),
        "expected InvalidParams, got {err:?}"
    );
}
