use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use grein_acp::{
    AcpInitializeResult, AcpSessionInfo, AcpSpawnConfig, AcpUsage, AgentDriver, AgentDriverError,
    AgentDriverFactory, DriverEvent,
};
use grein_cli::bootstrap::engine_deps_for_storage;
use grein_cli::engine::{
    InProcessEngine, RaceUseCasePort, RegisteredAgentProvider, ThreadUseCasePort,
};
use grein_cli::subagent_watch::NoopSubagentObserver;
use grein_core::model::{AuthorRole, RaceId, ThreadId};
use grein_core::port::dto::{
    EngineStreamEvent, LiveThreadPhase, RaceResolutionMode, RaceSnapshot, RaceStatus, RacerSpec,
    RacerStatus, ResolveRaceWinnerRequest, StartRaceRequest,
};
use grein_core::port::outbound::SessionRepository;
use grein_core::storage::sqlite::SqliteStorage;
use grein_workspace::{GitWorktreeDriver, RoutingWorkspaceIsolator, ShadowCopyIsolator};
use serde_json::{json, Value};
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
        "git {args:?} failed in {}: {}",
        dir.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn init_git_repo(dir: &Path) -> PathBuf {
    std::fs::create_dir_all(dir).expect("mkdir repo");
    run_git(dir, &["init"]);
    run_git(dir, &["config", "user.name", "Grein Test"]);
    run_git(dir, &["config", "user.email", "test@grein.dev"]);
    std::fs::write(dir.join("README.md"), "base line\n").expect("write README");
    run_git(dir, &["add", "."]);
    run_git(dir, &["commit", "-m", "initial"]);
    std::fs::canonicalize(dir).expect("canon repo")
}

#[derive(Clone, Copy)]
enum DriverBehavior {
    WriteAndCommit { tag: &'static str },
    WriteThenHoldUntilCancelled { tag: &'static str, used_tokens: u64 },
}

struct ConcurrencyTestDriver {
    running: AtomicBool,
    next_session_seq: AtomicUsize,
    cancel_calls: AtomicUsize,
    behavior: DriverBehavior,
    session_cwds: Mutex<HashMap<String, PathBuf>>,
    subscribers: Mutex<HashMap<String, Vec<mpsc::UnboundedSender<DriverEvent>>>>,
    early_events: Mutex<HashMap<String, Vec<DriverEvent>>>,
    cancel_notifiers: Mutex<HashMap<String, Arc<Notify>>>,
}

impl ConcurrencyTestDriver {
    fn new(behavior: DriverBehavior) -> Self {
        Self {
            running: AtomicBool::new(true),
            next_session_seq: AtomicUsize::new(1),
            cancel_calls: AtomicUsize::new(0),
            behavior,
            session_cwds: Mutex::new(HashMap::new()),
            subscribers: Mutex::new(HashMap::new()),
            early_events: Mutex::new(HashMap::new()),
            cancel_notifiers: Mutex::new(HashMap::new()),
        }
    }

    fn cancel_count(&self) -> usize {
        self.cancel_calls.load(Ordering::SeqCst)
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
impl AgentDriver for ConcurrencyTestDriver {
    fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    async fn initialize(&self) -> Result<AcpInitializeResult, AgentDriverError> {
        Ok(AcpInitializeResult {
            protocol_version: 1,
            agent_name: Some("race-concurrency-stub".into()),
            agent_version: Some("1.0".into()),
            ..Default::default()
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
        let session_id = format!("conc-sess-{seq}");
        self.session_cwds
            .lock()
            .unwrap()
            .insert(session_id.clone(), cwd.to_path_buf());
        Ok(AcpSessionInfo {
            session_id,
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

    async fn submit_prompt(&self, session_id: &str, _prompt: &str) -> Result<(), AgentDriverError> {
        let cwd = self
            .session_cwds
            .lock()
            .unwrap()
            .get(session_id)
            .cloned()
            .expect("session cwd recorded");

        match self.behavior {
            DriverBehavior::WriteAndCommit { tag } => {
                std::fs::write(cwd.join(format!("{tag}.txt")), format!("{tag} line\n"))
                    .expect("write tag file");
                run_git(&cwd, &["config", "user.name", "Grein Test"]);
                run_git(&cwd, &["config", "user.email", "test@grein.dev"]);
                run_git(&cwd, &["add", "."]);
                run_git(&cwd, &["commit", "-m", tag]);

                self.emit(
                    session_id,
                    DriverEvent::UsageUpdate {
                        session_id: session_id.to_string(),
                        used: 120,
                        size: 8000,
                        parent_tool_use_id: None,
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::StreamChunk {
                        session_id: session_id.to_string(),
                        text: "done".into(),
                        parent_tool_use_id: None,
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::PromptCompleted {
                        session_id: session_id.to_string(),
                        stop_reason: "end_turn".into(),
                        usage: Some(AcpUsage {
                            input_tokens: 120,
                            output_tokens: 30,
                            total_tokens: 150,
                            ..Default::default()
                        }),
                    },
                );
            }
            DriverBehavior::WriteThenHoldUntilCancelled { tag, used_tokens } => {
                std::fs::write(cwd.join(format!("{tag}.txt")), format!("{tag} work\n"))
                    .expect("write held file");
                let notify = Arc::new(Notify::new());
                self.cancel_notifiers
                    .lock()
                    .unwrap()
                    .insert(session_id.to_string(), Arc::clone(&notify));
                self.emit(
                    session_id,
                    DriverEvent::UsageUpdate {
                        session_id: session_id.to_string(),
                        used: used_tokens,
                        size: 8000,
                        parent_tool_use_id: None,
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::ToolCall {
                        session_id: session_id.to_string(),
                        tool_call_id: "tc-hold".into(),
                        name: "Edit".into(),
                        title: "Working".into(),
                        args: json!({}),
                        status: "pending".into(),
                        kind: Some("edit".into()),
                        claude_tool_name: None,
                        raw_input: None,
                        parent_tool_use_id: None,
                    },
                );
                notify.notified().await;
                self.emit(
                    session_id,
                    DriverEvent::PromptCompleted {
                        session_id: session_id.to_string(),
                        stop_reason: "cancelled".into(),
                        usage: None,
                    },
                );
            }
        }
        Ok(())
    }

    async fn respond_permission(
        &self,
        _request_id: Value,
        _option_id: Option<&str>,
    ) -> Result<(), AgentDriverError> {
        Ok(())
    }

    async fn cancel_session(&self, session_id: &str) -> Result<(), AgentDriverError> {
        self.cancel_calls.fetch_add(1, Ordering::SeqCst);
        if let Some(notify) = self.cancel_notifiers.lock().unwrap().remove(session_id) {
            notify.notify_waiters();
        }
        Ok(())
    }

    async fn close_session(&self, _session_id: &str) -> Result<(), AgentDriverError> {
        Ok(())
    }

    async fn shutdown(&self) -> Result<(), AgentDriverError> {
        self.running.store(false, Ordering::SeqCst);
        let notifiers: Vec<Arc<Notify>> = self
            .cancel_notifiers
            .lock()
            .unwrap()
            .drain()
            .map(|(_, n)| n)
            .collect();
        for n in notifiers {
            n.notify_waiters();
        }
        Ok(())
    }
}

struct DriverFactoryStub {
    driver: Arc<ConcurrencyTestDriver>,
}

#[async_trait]
impl AgentDriverFactory for DriverFactoryStub {
    async fn spawn(&self, _cfg: &AcpSpawnConfig) -> Result<Arc<dyn AgentDriver>, AgentDriverError> {
        Ok(Arc::clone(&self.driver) as Arc<dyn AgentDriver>)
    }
}

fn make_provider(id: &str, driver: Arc<ConcurrencyTestDriver>) -> RegisteredAgentProvider {
    RegisteredAgentProvider {
        id: id.into(),
        plugin_id: format!("agent.{id}"),
        display_name: id.to_string(),
        kind: "acp".into(),
        available: true,
        executable: Some(format!("/bin/{id}")),
        args: Vec::new(),
        auth_method: None,
        install_hint: None,
        driver_factory: Arc::new(DriverFactoryStub { driver }),
        subagent_observer: Arc::new(NoopSubagentObserver::new()),
        quota_provider: None,
    }
}

fn build_engine(
    temp_root: &Path,
    repo_dir: &Path,
    providers: Vec<RegisteredAgentProvider>,
) -> (Arc<InProcessEngine>, Arc<SqliteStorage>) {
    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory sqlite"));
    let mut deps = engine_deps_for_storage(
        Arc::clone(&storage) as Arc<dyn SessionRepository>,
        repo_dir.to_path_buf(),
        None,
    );
    deps.providers = providers;
    deps.worktrees_base_dir = Some(temp_root.join("worktrees"));
    deps.shadow_base_dir = Some(temp_root.join("shadows"));
    deps.snapshots_base_dir = Some(temp_root.join("snapshots"));
    deps.workspace = Arc::new(RoutingWorkspaceIsolator::with_drivers(
        Arc::new(GitWorktreeDriver::with_worktrees_base(
            temp_root.join("worktrees"),
        )),
        Arc::new(
            ShadowCopyIsolator::with_shadow_base(temp_root.join("shadows"))
                .with_snapshots_base_dir(temp_root.join("snapshots")),
        ),
    ));
    let engine = Arc::new(InProcessEngine::with_dependencies(deps).expect("engine"));
    (engine, storage)
}

async fn wait_for_race_status(
    rx: &mut mpsc::Receiver<EngineStreamEvent>,
    race_id: &RaceId,
    expected: RaceStatus,
) -> RaceSnapshot {
    timeout(Duration::from_secs(5), async {
        loop {
            match rx.recv().await {
                Some(EngineStreamEvent::RaceUpdated { race })
                    if race.id == *race_id && race.status == expected =>
                {
                    break *race;
                }
                Some(_) => continue,
                None => panic!("event stream closed waiting for race status {expected:?}"),
            }
        }
    })
    .await
    .expect("timed out waiting for RaceUpdated")
}

async fn wait_for_race_predicate<F>(
    rx: &mut mpsc::Receiver<EngineStreamEvent>,
    race_id: &RaceId,
    mut pred: F,
) -> RaceSnapshot
where
    F: FnMut(&RaceSnapshot) -> bool,
{
    timeout(Duration::from_secs(5), async {
        loop {
            match rx.recv().await {
                Some(EngineStreamEvent::RaceUpdated { race })
                    if race.id == *race_id && pred(&race) =>
                {
                    break *race;
                }
                Some(_) => continue,
                None => panic!("event stream closed waiting for race predicate"),
            }
        }
    })
    .await
    .expect("timed out waiting for RaceUpdated predicate")
}

fn count_parent_landmarks(storage: &SqliteStorage, parent_tid: ThreadId) -> usize {
    let parent = storage
        .get_thread(parent_tid)
        .unwrap()
        .expect("parent thread");
    let mut cursor = Some(parent.active_leaf_id);
    let mut count = 0usize;
    while let Some(nid) = cursor {
        let Some(node) = storage.get_node(nid).unwrap() else {
            break;
        };
        if node.role == AuthorRole::System && node.content.contains("Race winner") {
            count += 1;
        }
        cursor = node.parent_id;
    }
    count
}

#[tokio::test]
async fn concurrent_resolve_race_winner_serializes_and_writes_single_landmark() {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo = init_git_repo(&temp.path().join("repo"));
    let p1 = Arc::new(ConcurrencyTestDriver::new(DriverBehavior::WriteAndCommit {
        tag: "cand-a",
    }));
    let p2 = Arc::new(ConcurrencyTestDriver::new(DriverBehavior::WriteAndCommit {
        tag: "cand-b",
    }));
    let (engine, storage) = build_engine(
        temp.path(),
        &repo,
        vec![make_provider("p1", p1), make_provider("p2", p2)],
    );

    let main = engine.ensure_main_thread().await.expect("ensure main");
    let main_tid: ThreadId = serde_json::from_value(json!(main.thread_id)).unwrap();
    let mut rx = engine.subscribe_tui_events();

    let race = engine
        .start_race(StartRaceRequest {
            parent_thread_id: main_tid,
            prompt: "Concurrent resolve test".into(),
            racers: vec![
                RacerSpec {
                    provider_id: Some("p1".into()),
                    label: Some("A".into()),
                    ..Default::default()
                },
                RacerSpec {
                    provider_id: Some("p2".into()),
                    label: Some("B".into()),
                    ..Default::default()
                },
            ],
        })
        .await
        .expect("start_race");
    wait_for_race_status(&mut rx, &race.id, RaceStatus::Ready).await;

    let req_apply = ResolveRaceWinnerRequest {
        race_id: race.id,
        winner_thread_id: race.racers[0].thread_id,
        mode: RaceResolutionMode::Apply,
        allow_dirty_target: false,
        prune_losers: false,
    };
    let req_adopt = ResolveRaceWinnerRequest {
        race_id: race.id,
        winner_thread_id: race.racers[1].thread_id,
        mode: RaceResolutionMode::Adopt,
        allow_dirty_target: false,
        prune_losers: false,
    };

    let (res_a, res_b) = tokio::join!(
        engine.resolve_race_winner(req_apply),
        engine.resolve_race_winner(req_adopt),
    );

    match (res_a, res_b) {
        (Ok(ok_res), Err(err)) | (Err(err), Ok(ok_res)) => {
            assert_eq!(ok_res.race.status, RaceStatus::Resolved);
            assert!(
                err.to_string().contains("already resolved"),
                "unexpected second resolve error: {err}"
            );
        }
        (Ok(_), Ok(_)) => panic!("both concurrent resolve_race_winner calls succeeded"),
        (Err(e1), Err(e2)) => {
            panic!("both concurrent resolve_race_winner calls failed: {e1}; {e2}")
        }
    }

    assert_eq!(
        count_parent_landmarks(&storage, main_tid),
        1,
        "parent thread must receive exactly one DecisionLandmark"
    );

    engine.shutdown().await;
}

#[tokio::test]
async fn resolving_apply_while_racer_running_cancels_active_and_preserves_stream_updates() {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo = init_git_repo(&temp.path().join("repo"));
    let winner_driver = Arc::new(ConcurrencyTestDriver::new(DriverBehavior::WriteAndCommit {
        tag: "fast-win",
    }));
    let held_driver = Arc::new(ConcurrencyTestDriver::new(
        DriverBehavior::WriteThenHoldUntilCancelled {
            tag: "slow-loser",
            used_tokens: 333,
        },
    ));

    let (engine, _storage) = build_engine(
        temp.path(),
        &repo,
        vec![
            make_provider("winner", Arc::clone(&winner_driver)),
            make_provider("held", Arc::clone(&held_driver)),
        ],
    );

    let main = engine.ensure_main_thread().await.expect("ensure main");
    let main_tid: ThreadId = serde_json::from_value(json!(main.thread_id)).unwrap();
    let mut rx = engine.subscribe_tui_events();

    let race = engine
        .start_race(StartRaceRequest {
            parent_thread_id: main_tid,
            prompt: "Apply while sibling running".into(),
            racers: vec![
                RacerSpec {
                    provider_id: Some("winner".into()),
                    label: Some("Fast".into()),
                    ..Default::default()
                },
                RacerSpec {
                    provider_id: Some("held".into()),
                    label: Some("Slow".into()),
                    ..Default::default()
                },
            ],
        })
        .await
        .expect("start_race");

    // Wait until slot 0 completed and slot 1 has entered RunningTools with token usage recorded.
    wait_for_race_predicate(&mut rx, &race.id, |r| {
        r.racers[0].status == RacerStatus::Completed
            && matches!(
                r.racers[1].live_phase,
                Some(LiveThreadPhase::RunningTools { .. })
            )
            && r.racers[1].input_tokens >= 333
    })
    .await;

    let resolved = engine
        .resolve_race_winner(ResolveRaceWinnerRequest {
            race_id: race.id,
            winner_thread_id: race.racers[0].thread_id,
            mode: RaceResolutionMode::Apply,
            allow_dirty_target: false,
            prune_losers: false,
        })
        .await
        .expect("resolve Apply while sibling running");

    assert_eq!(resolved.race.status, RaceStatus::Resolved);
    assert_eq!(resolved.race.racers[0].status, RacerStatus::Applied);
    assert!(resolved.race.racers[0].input_tokens >= 120);
    assert!(
        held_driver.cancel_count() >= 1,
        "active sibling racer must be cancelled during Apply"
    );
    assert_eq!(
        resolved.race.racers[1].input_tokens, 333,
        "concurrent stream token updates on sibling must be preserved"
    );
    assert_eq!(resolved.race.racers[1].status, RacerStatus::Cancelled);
    assert!(repo.join("fast-win.txt").is_file());

    engine.shutdown().await;
}

#[tokio::test]
async fn resolving_adopt_while_winner_running_cancels_before_adopt_and_preserves_updates() {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo = init_git_repo(&temp.path().join("repo"));
    let held_winner = Arc::new(ConcurrencyTestDriver::new(
        DriverBehavior::WriteThenHoldUntilCancelled {
            tag: "adopt-held",
            used_tokens: 444,
        },
    ));
    let held_loser = Arc::new(ConcurrencyTestDriver::new(
        DriverBehavior::WriteThenHoldUntilCancelled {
            tag: "loser-held",
            used_tokens: 222,
        },
    ));

    let (engine, storage) = build_engine(
        temp.path(),
        &repo,
        vec![
            make_provider("hwin", Arc::clone(&held_winner)),
            make_provider("hlose", Arc::clone(&held_loser)),
        ],
    );

    let main = engine.ensure_main_thread().await.expect("ensure main");
    let main_tid: ThreadId = serde_json::from_value(json!(main.thread_id)).unwrap();
    let mut rx = engine.subscribe_tui_events();

    let race = engine
        .start_race(StartRaceRequest {
            parent_thread_id: main_tid,
            prompt: "Adopt while running".into(),
            racers: vec![
                RacerSpec {
                    provider_id: Some("hwin".into()),
                    label: Some("HeldWinner".into()),
                    ..Default::default()
                },
                RacerSpec {
                    provider_id: Some("hlose".into()),
                    label: Some("HeldLoser".into()),
                    ..Default::default()
                },
            ],
        })
        .await
        .expect("start_race");

    wait_for_race_predicate(&mut rx, &race.id, |r| {
        matches!(
            r.racers[0].live_phase,
            Some(LiveThreadPhase::RunningTools { .. })
        ) && matches!(
            r.racers[1].live_phase,
            Some(LiveThreadPhase::RunningTools { .. })
        ) && r.racers[0].input_tokens >= 444
            && r.racers[1].input_tokens >= 222
    })
    .await;

    let adopted = engine
        .resolve_race_winner(ResolveRaceWinnerRequest {
            race_id: race.id,
            winner_thread_id: race.racers[0].thread_id,
            mode: RaceResolutionMode::Adopt,
            allow_dirty_target: false,
            prune_losers: true,
        })
        .await
        .expect("resolve Adopt while racers running");

    assert_eq!(adopted.race.status, RaceStatus::Resolved);
    assert_eq!(
        adopted.race.resolution_mode,
        Some(RaceResolutionMode::Adopt)
    );
    assert_eq!(adopted.race.racers[0].status, RacerStatus::Adopted);
    assert_eq!(adopted.race.racers[1].status, RacerStatus::Discarded);
    assert_eq!(adopted.race.racers[0].input_tokens, 444);
    assert_eq!(adopted.race.racers[1].input_tokens, 222);
    assert!(
        held_winner.cancel_count() >= 1 && held_loser.cancel_count() >= 1,
        "both active racers must be cancelled before Adopt completes"
    );

    let winner_wt = race.racers[0].worktree_path.as_deref().unwrap();
    let parent_after = storage.get_thread(main_tid).unwrap().unwrap();
    assert_eq!(parent_after.cwd.as_deref(), Some(winner_wt));
    assert!(Path::new(winner_wt).join("adopt-held.txt").is_file());

    // Confirm race remains Resolved in coordinator even after cancel-triggered PromptCompleted.
    let persisted = engine
        .list_races()
        .await
        .expect("list_races")
        .into_iter()
        .find(|r| r.id == race.id)
        .expect("race present");
    assert_eq!(persisted.status, RaceStatus::Resolved);
    assert_eq!(persisted.racers[0].status, RacerStatus::Adopted);

    engine.shutdown().await;
}

#[tokio::test]
async fn concurrent_cancel_and_resolve_serializes_cleanly() {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo = init_git_repo(&temp.path().join("repo"));
    let held_driver = Arc::new(ConcurrencyTestDriver::new(
        DriverBehavior::WriteThenHoldUntilCancelled {
            tag: "held",
            used_tokens: 555,
        },
    ));
    let done_driver = Arc::new(ConcurrencyTestDriver::new(DriverBehavior::WriteAndCommit {
        tag: "done",
    }));

    let (engine, storage) = build_engine(
        temp.path(),
        &repo,
        vec![
            make_provider("held", held_driver),
            make_provider("done", done_driver),
        ],
    );

    let main = engine.ensure_main_thread().await.expect("ensure main");
    let main_tid: ThreadId = serde_json::from_value(json!(main.thread_id)).unwrap();
    let mut rx = engine.subscribe_tui_events();

    let race = engine
        .start_race(StartRaceRequest {
            parent_thread_id: main_tid,
            prompt: "Cancel vs resolve race".into(),
            racers: vec![
                RacerSpec {
                    provider_id: Some("held".into()),
                    label: Some("Held".into()),
                    ..Default::default()
                },
                RacerSpec {
                    provider_id: Some("done".into()),
                    label: Some("Done".into()),
                    ..Default::default()
                },
            ],
        })
        .await
        .expect("start_race");

    wait_for_race_predicate(&mut rx, &race.id, |r| {
        r.racers[1].status == RacerStatus::Completed
            && matches!(
                r.racers[0].live_phase,
                Some(LiveThreadPhase::RunningTools { .. })
            )
            && r.racers[0].input_tokens >= 555
    })
    .await;

    let (cancel_res, resolve_res) = tokio::join!(
        engine.cancel_race(&race.id),
        engine.resolve_race_winner(ResolveRaceWinnerRequest {
            race_id: race.id,
            winner_thread_id: race.racers[1].thread_id,
            mode: RaceResolutionMode::Apply,
            allow_dirty_target: false,
            prune_losers: false,
        }),
    );

    let cancel_snap = cancel_res.expect("cancel_race returns current or cancelled snapshot");
    match resolve_res {
        Ok(resolved) => {
            assert_eq!(resolved.race.status, RaceStatus::Resolved);
            assert_eq!(cancel_snap.status, RaceStatus::Resolved);
            assert_eq!(count_parent_landmarks(&storage, main_tid), 1);
        }
        Err(err) => {
            assert!(
                err.to_string().contains("cancelled"),
                "expected cancelled error, got: {err}"
            );
            assert_eq!(cancel_snap.status, RaceStatus::Cancelled);
            assert_eq!(count_parent_landmarks(&storage, main_tid), 0);
        }
    }

    let persisted = engine
        .list_races()
        .await
        .expect("list_races")
        .into_iter()
        .find(|r| r.id == race.id)
        .expect("race present");
    assert_eq!(persisted.status, cancel_snap.status);

    engine.shutdown().await;
}
