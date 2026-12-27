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
use grein_cli::bootstrap::adapter::{EngineClientPort, InitialSessionMode, LazyPrefsRepository};
use grein_cli::bootstrap::engine_deps_for_storage;
use grein_cli::engine::{
    dispatch_json_rpc, InProcessEngine, RaceUseCasePort, RegisteredAgentProvider,
    ThreadUseCasePort, UnixSocketEngineClient,
};
use grein_cli::subagent_watch::NoopSubagentObserver;
use grein_core::model::{AuthorRole, RaceId, ThreadId};
use grein_core::port::dto::{
    EngineStreamEvent, LiveThreadPhase, RaceApplyPreflight, RaceResolutionMode, RaceSnapshot,
    RaceStatus, RacerSpec, RacerStatus, ResolveRaceWinnerRequest, StartRaceRequest,
};
use grein_core::port::outbound::SessionRepository;
use grein_core::storage::sqlite::SqliteStorage;
use grein_tui::engine_port::TuiEnginePort;
use grein_workspace::{GitWorktreeDriver, RoutingWorkspaceIsolator, ShadowCopyIsolator};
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
    WriteUncommitted { tag: &'static str },
    ConflictEdit { tag: &'static str },
    HoldUntilCancelled,
}

struct RaceTestDriver {
    running: AtomicBool,
    next_session_seq: AtomicUsize,
    behavior: DriverBehavior,
    session_cwds: Mutex<HashMap<String, PathBuf>>,
    subscribers: Mutex<HashMap<String, Vec<mpsc::UnboundedSender<DriverEvent>>>>,
    early_events: Mutex<HashMap<String, Vec<DriverEvent>>>,
    cancel_notifiers: Mutex<HashMap<String, Arc<Notify>>>,
}

impl RaceTestDriver {
    fn new(behavior: DriverBehavior) -> Self {
        Self {
            running: AtomicBool::new(true),
            next_session_seq: AtomicUsize::new(1),
            behavior,
            session_cwds: Mutex::new(HashMap::new()),
            subscribers: Mutex::new(HashMap::new()),
            early_events: Mutex::new(HashMap::new()),
            cancel_notifiers: Mutex::new(HashMap::new()),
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
impl AgentDriver for RaceTestDriver {
    fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    async fn initialize(&self) -> Result<AcpInitializeResult, AgentDriverError> {
        Ok(AcpInitializeResult {
            protocol_version: 1,
            agent_name: Some("race-stub".into()),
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
        let session_id = format!("race-sess-{seq}");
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
                std::fs::write(cwd.join("README.md"), format!("base line\n{tag}\n"))
                    .expect("write README");
                std::fs::write(cwd.join(format!("{tag}.txt")), format!("{tag} line 1\n"))
                    .expect("write tag file");
                run_git(&cwd, &["config", "user.name", "Grein Test"]);
                run_git(&cwd, &["config", "user.email", "test@grein.dev"]);
                run_git(&cwd, &["add", "."]);
                run_git(&cwd, &["commit", "-m", tag]);
            }
            DriverBehavior::WriteUncommitted { tag } => {
                std::fs::write(cwd.join("README.md"), format!("base line\n{tag}\n"))
                    .expect("write README");
            }
            DriverBehavior::ConflictEdit { tag } => {
                std::fs::write(
                    cwd.join("README.md"),
                    format!("{tag} completely replaced\n"),
                )
                .expect("overwrite README");
            }
            DriverBehavior::HoldUntilCancelled => {
                let notify = Arc::new(Notify::new());
                self.cancel_notifiers
                    .lock()
                    .unwrap()
                    .insert(session_id.to_string(), Arc::clone(&notify));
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
                return Ok(());
            }
        }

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
            DriverEvent::ToolCall {
                session_id: session_id.to_string(),
                tool_call_id: "tc-1".into(),
                name: "Write".into(),
                title: "Write file".into(),
                args: json!({}),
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
                tool_call_id: "tc-1".into(),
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
                    output_tokens: 45,
                    total_tokens: 165,
                    ..Default::default()
                }),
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

    async fn cancel_session(&self, session_id: &str) -> Result<(), AgentDriverError> {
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

struct RaceDriverFactory {
    driver: Arc<RaceTestDriver>,
}

#[async_trait]
impl AgentDriverFactory for RaceDriverFactory {
    async fn spawn(&self, _cfg: &AcpSpawnConfig) -> Result<Arc<dyn AgentDriver>, AgentDriverError> {
        Ok(Arc::clone(&self.driver) as Arc<dyn AgentDriver>)
    }
}

fn make_provider(id: &str, driver: Arc<RaceTestDriver>) -> RegisteredAgentProvider {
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
        driver_factory: Arc::new(RaceDriverFactory { driver }),
        subagent_observer: Arc::new(NoopSubagentObserver::new()),
        quota_provider: None,
    }
}

fn build_race_engine(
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

#[tokio::test]
async fn start_race_validates_bounds_and_rolls_back_on_worktree_failure() {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo = init_git_repo(&temp.path().join("repo"));
    let alpha = Arc::new(RaceTestDriver::new(DriverBehavior::WriteUncommitted {
        tag: "a",
    }));
    let (engine, storage) =
        build_race_engine(temp.path(), &repo, vec![make_provider("alpha", alpha)]);

    let main = engine.ensure_main_thread().await.expect("ensure main");
    let main_tid: ThreadId = serde_json::from_value(json!(main.thread_id)).unwrap();

    // Empty prompt rejected.
    let err = engine
        .start_race(StartRaceRequest {
            parent_thread_id: main_tid,
            prompt: "   ".into(),
            racers: vec![
                RacerSpec {
                    provider_id: Some("alpha".into()),
                    ..Default::default()
                },
                RacerSpec {
                    provider_id: Some("alpha".into()),
                    ..Default::default()
                },
            ],
        })
        .await
        .expect_err("empty prompt must fail");
    assert!(err.to_string().contains("empty"));

    // < 2 racers and > 3 racers rejected.
    for count in [1usize, 4usize] {
        let racers = (0..count)
            .map(|_| RacerSpec {
                provider_id: Some("alpha".into()),
                ..Default::default()
            })
            .collect();
        let err = engine
            .start_race(StartRaceRequest {
                parent_thread_id: main_tid,
                prompt: "solve".into(),
                racers,
            })
            .await
            .expect_err("invalid racer count must fail");
        assert!(err.to_string().contains("between 2 and 3"));
    }

    // Group parent rejected.
    let group = engine
        .create_group(Some("Grp"), None)
        .await
        .expect("create_group");
    let group_tid: ThreadId = serde_json::from_value(json!(group.thread_id)).unwrap();
    let err = engine
        .start_race(StartRaceRequest {
            parent_thread_id: group_tid,
            prompt: "solve".into(),
            racers: vec![RacerSpec::default(), RacerSpec::default()],
        })
        .await
        .expect_err("group thread race must fail");
    assert!(err.to_string().contains("group"));

    // Partial failure rollback: create an agent thread whose cwd does not exist on disk.
    let broken_dir = temp.path().join("does-not-exist-dir");
    std::fs::create_dir_all(&broken_dir).expect("mkdir");
    let broken_str = broken_dir.to_string_lossy().into_owned();
    let broken_parent = engine
        .create_root_thread_in_cwd(Some("Broken"), Some(&broken_str))
        .await
        .expect("create broken parent");
    std::fs::remove_dir_all(&broken_dir).expect("remove dir to force worktree failure");
    let broken_tid: ThreadId = serde_json::from_value(json!(broken_parent.thread_id)).unwrap();

    let count_before = storage.list_threads().unwrap().len();
    let err = engine
        .start_race(StartRaceRequest {
            parent_thread_id: broken_tid,
            prompt: "solve".into(),
            racers: vec![
                RacerSpec {
                    provider_id: Some("alpha".into()),
                    ..Default::default()
                },
                RacerSpec {
                    provider_id: Some("alpha".into()),
                    ..Default::default()
                },
            ],
        })
        .await
        .expect_err("missing cwd must fail during worktree allocation");
    assert!(err.to_string().contains("worktree"));
    let count_after = storage.list_threads().unwrap().len();
    assert_eq!(
        count_before, count_after,
        "rollback must remove forked racer thread on worktree error"
    );
    assert!(engine.list_races().await.unwrap().is_empty());

    engine.shutdown().await;
}

#[tokio::test]
async fn two_racer_parallel_execution_committed_delta_preflight_dirty_refusal_and_clean_apply() {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo = init_git_repo(&temp.path().join("repo"));
    let alpha = Arc::new(RaceTestDriver::new(DriverBehavior::WriteAndCommit {
        tag: "alpha-commit",
    }));
    let beta = Arc::new(RaceTestDriver::new(DriverBehavior::WriteUncommitted {
        tag: "beta-dirty",
    }));
    let (engine, storage) = build_race_engine(
        temp.path(),
        &repo,
        vec![make_provider("alpha", alpha), make_provider("beta", beta)],
    );

    let main = engine.ensure_main_thread().await.expect("ensure main");
    let main_tid: ThreadId = serde_json::from_value(json!(main.thread_id)).unwrap();
    let mut rx = engine.subscribe_tui_events();

    let started = engine
        .start_race(StartRaceRequest {
            parent_thread_id: main_tid,
            prompt: "Implement feature X".into(),
            racers: vec![
                RacerSpec {
                    provider_id: Some("alpha".into()),
                    model_override: Some("model-a".into()),
                    effort_override: Some("high".into()),
                    label: Some("Alpha".into()),
                },
                RacerSpec {
                    provider_id: Some("beta".into()),
                    model_override: None,
                    effort_override: None,
                    label: Some("Beta".into()),
                },
            ],
        })
        .await
        .expect("start_race");

    assert_eq!(started.racers.len(), 2);
    let expected_worktrees_root =
        std::fs::canonicalize(temp.path().join("worktrees")).expect("canonicalize worktrees root");
    for racer in &started.racers {
        let wt_path = racer
            .worktree_path
            .as_deref()
            .expect("racer must have worktree_path");
        let canonical_wt =
            std::fs::canonicalize(wt_path).expect("canonicalize racer worktree_path");
        assert!(
            canonical_wt.starts_with(&expected_worktrees_root),
            "racer worktree {} must live inside {}",
            canonical_wt.display(),
            expected_worktrees_root.display()
        );
    }
    assert_ne!(
        started.racers[0].worktree_path,
        started.racers[1].worktree_path
    );
    assert_eq!(started.racers[0].model_override.as_deref(), Some("model-a"));
    assert_eq!(started.racers[0].effort_override.as_deref(), Some("high"));

    let ready = wait_for_race_status(&mut rx, &started.id, RaceStatus::Ready).await;
    assert!(ready
        .racers
        .iter()
        .all(|r| r.status == RacerStatus::Completed));

    // Wait briefly for debounced/urgent delta refresh to record committed racer stats.
    let mut alpha_snap = ready.racers[0].clone();
    if alpha_snap.files_changed == 0 {
        let updated = timeout(Duration::from_secs(3), async {
            loop {
                match rx.recv().await {
                    Some(EngineStreamEvent::RaceUpdated { race })
                        if race.id == started.id && race.racers[0].files_changed > 0 =>
                    {
                        break *race;
                    }
                    Some(_) => continue,
                    None => panic!("stream closed"),
                }
            }
        })
        .await
        .expect("delta update for committed racer");
        alpha_snap = updated.racers[0].clone();
    }
    assert!(
        alpha_snap.files_changed >= 2,
        "committed racer delta from base must include README.md + alpha-commit.txt: {alpha_snap:?}"
    );
    assert!(alpha_snap.insertions >= 2);
    assert!(alpha_snap.input_tokens >= 120);

    // Base repo must still be untouched before resolution.
    assert_eq!(
        std::fs::read_to_string(repo.join("README.md")).unwrap(),
        "base line\n"
    );

    // Preflight winner 0 -> Clean.
    let preflighted = engine
        .preflight_race_winner(&started.id, &alpha_snap.thread_id)
        .await
        .expect("preflight");
    assert_eq!(
        preflighted.racers[0].preflight,
        Some(RaceApplyPreflight::Clean)
    );

    // Dirty base repo must refuse Apply when allow_dirty_target == false.
    std::fs::write(repo.join("README.md"), "dirty base\n").unwrap();
    let dirty_err = engine
        .resolve_race_winner(ResolveRaceWinnerRequest {
            race_id: started.id,
            winner_thread_id: alpha_snap.thread_id,
            mode: RaceResolutionMode::Apply,
            allow_dirty_target: false,
            prune_losers: true,
        })
        .await
        .expect_err("dirty target must refuse Apply");
    assert!(dirty_err.to_string().contains("uncommitted"));

    // Restore base repo cleanly and Apply with prune_losers = true.
    run_git(&repo, &["checkout", "--", "README.md"]);
    let resolved = engine
        .resolve_race_winner(ResolveRaceWinnerRequest {
            race_id: started.id,
            winner_thread_id: alpha_snap.thread_id,
            mode: RaceResolutionMode::Apply,
            allow_dirty_target: false,
            prune_losers: true,
        })
        .await
        .expect("clean Apply");
    assert!(resolved.conflicting_files.is_empty());
    assert!(resolved.files_changed >= 2);
    assert_eq!(resolved.race.status, RaceStatus::Resolved);
    assert_eq!(resolved.race.winner_thread_id, Some(alpha_snap.thread_id));
    assert_eq!(
        resolved.race.resolution_mode,
        Some(RaceResolutionMode::Apply)
    );
    assert_eq!(resolved.race.racers[0].status, RacerStatus::Applied);
    assert_eq!(resolved.race.racers[1].status, RacerStatus::Discarded);

    // Base repo contains winner's applied edits.
    assert!(std::fs::read_to_string(repo.join("README.md"))
        .unwrap()
        .contains("alpha-commit"));
    assert!(repo.join("alpha-commit.txt").is_file());

    // Parent thread DAG received a DecisionLandmark node.
    let parent_after = storage.get_thread(main_tid).unwrap().expect("parent");
    let leaf = storage
        .get_node(parent_after.active_leaf_id)
        .unwrap()
        .expect("landmark leaf");
    assert_eq!(leaf.role, AuthorRole::System);
    assert!(leaf.content.contains("Race winner applied"));

    // Loser thread & worktree were pruned.
    let loser_tid = started.racers[1].thread_id;
    let loser_wt = PathBuf::from(started.racers[1].worktree_path.as_ref().unwrap());
    assert!(storage.get_thread(loser_tid).unwrap().is_none());
    assert!(!loser_wt.exists());

    // Double-resolve rejected cleanly.
    let double_err = engine
        .resolve_race_winner(ResolveRaceWinnerRequest {
            race_id: started.id,
            winner_thread_id: alpha_snap.thread_id,
            mode: RaceResolutionMode::Apply,
            allow_dirty_target: false,
            prune_losers: false,
        })
        .await
        .expect_err("double resolve must fail");
    assert!(double_err.to_string().contains("already resolved"));

    engine.shutdown().await;
}

#[tokio::test]
async fn three_racer_conflict_preserves_winner_worktree_and_adopt_switches_parent_cwd() {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo = init_git_repo(&temp.path().join("repo"));
    let conflict_driver = Arc::new(RaceTestDriver::new(DriverBehavior::ConflictEdit {
        tag: "racer1",
    }));
    let driver2 = Arc::new(RaceTestDriver::new(DriverBehavior::WriteUncommitted {
        tag: "racer2",
    }));
    let driver3 = Arc::new(RaceTestDriver::new(DriverBehavior::WriteUncommitted {
        tag: "racer3",
    }));

    let (engine, storage) = build_race_engine(
        temp.path(),
        &repo,
        vec![
            make_provider("p1", conflict_driver),
            make_provider("p2", driver2),
            make_provider("p3", driver3),
        ],
    );

    let main = engine.ensure_main_thread().await.expect("ensure main");
    let main_tid: ThreadId = serde_json::from_value(json!(main.thread_id)).unwrap();
    let mut rx = engine.subscribe_tui_events();

    let race1 = engine
        .start_race(StartRaceRequest {
            parent_thread_id: main_tid,
            prompt: "Edit README".into(),
            racers: vec![
                RacerSpec {
                    provider_id: Some("p1".into()),
                    ..Default::default()
                },
                RacerSpec {
                    provider_id: Some("p2".into()),
                    ..Default::default()
                },
                RacerSpec {
                    provider_id: Some("p3".into()),
                    ..Default::default()
                },
            ],
        })
        .await
        .expect("start 3-racer race");

    wait_for_race_status(&mut rx, &race1.id, RaceStatus::Ready).await;

    // Advance base repo with a conflicting commit on README.md.
    std::fs::write(repo.join("README.md"), "base advanced conflicting line\n").unwrap();
    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-m", "base-conflict"]);

    let winner1_tid = race1.racers[0].thread_id;
    let preflight = engine
        .preflight_race_winner(&race1.id, &winner1_tid)
        .await
        .expect("preflight conflict");
    assert!(matches!(
        preflight.racers[0].preflight,
        Some(RaceApplyPreflight::Conflicts { ref files }) if files.iter().any(|f| f == "README.md")
    ));

    let apply_conflict = engine
        .resolve_race_winner(ResolveRaceWinnerRequest {
            race_id: race1.id,
            winner_thread_id: winner1_tid,
            mode: RaceResolutionMode::Apply,
            allow_dirty_target: false,
            prune_losers: true,
        })
        .await
        .expect("apply with conflicts");
    assert!(apply_conflict
        .conflicting_files
        .iter()
        .any(|f| f == "README.md"));

    // Safety invariant: winner worktree & thread MUST survive conflict apply even with prune_losers=true!
    let winner1_wt = PathBuf::from(race1.racers[0].worktree_path.as_ref().unwrap());
    assert!(winner1_wt.is_dir(), "winner worktree preserved on conflict");
    assert!(storage.get_thread(winner1_tid).unwrap().is_some());
    assert!(storage
        .get_thread(race1.racers[1].thread_id)
        .unwrap()
        .is_none());
    assert!(storage
        .get_thread(race1.racers[2].thread_id)
        .unwrap()
        .is_none());

    // Clean conflict state on base repo for Adopt test.
    run_git(&repo, &["reset", "--hard", "HEAD"]);
    let race2 = engine
        .start_race(StartRaceRequest {
            parent_thread_id: main_tid,
            prompt: "Adopt test".into(),
            racers: vec![
                RacerSpec {
                    provider_id: Some("p2".into()),
                    ..Default::default()
                },
                RacerSpec {
                    provider_id: Some("p3".into()),
                    ..Default::default()
                },
            ],
        })
        .await
        .expect("start race2");
    wait_for_race_status(&mut rx, &race2.id, RaceStatus::Ready).await;

    let adopt_winner = race2.racers[1].thread_id;
    let adopt_wt = race2.racers[1].worktree_path.clone().unwrap();
    let adopted = engine
        .resolve_race_winner(ResolveRaceWinnerRequest {
            race_id: race2.id,
            winner_thread_id: adopt_winner,
            mode: RaceResolutionMode::Adopt,
            allow_dirty_target: false,
            prune_losers: true,
        })
        .await
        .expect("adopt");
    assert_eq!(
        adopted.race.resolution_mode,
        Some(RaceResolutionMode::Adopt)
    );
    assert_eq!(adopted.race.racers[1].status, RacerStatus::Adopted);
    assert_eq!(adopted.race.racers[0].status, RacerStatus::Discarded);

    let parent_after = storage.get_thread(main_tid).unwrap().unwrap();
    assert_eq!(parent_after.cwd.as_deref(), Some(adopt_wt.as_str()));
    assert!(Path::new(&adopt_wt).is_dir());
    assert!(storage
        .get_thread(race2.racers[0].thread_id)
        .unwrap()
        .is_none());

    engine.shutdown().await;
}

#[tokio::test]
async fn cancel_race_keep_mode_and_rpc_stale_fallback() {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo = init_git_repo(&temp.path().join("repo"));
    let holder = Arc::new(RaceTestDriver::new(DriverBehavior::HoldUntilCancelled));
    let keeper = Arc::new(RaceTestDriver::new(DriverBehavior::WriteUncommitted {
        tag: "keep",
    }));

    let (engine, _storage) = build_race_engine(
        temp.path(),
        &repo,
        vec![
            make_provider("holder", Arc::clone(&holder)),
            make_provider("keeper", keeper),
        ],
    );

    let main = engine.ensure_main_thread().await.expect("ensure main");
    let main_tid: ThreadId = serde_json::from_value(json!(main.thread_id)).unwrap();
    let mut rx = engine.subscribe_tui_events();

    // Cancel running race.
    let cancel_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "session.start_race",
        "params": {
            "parent_thread_id": main.thread_id,
            "prompt": "hold_until_cancelled",
            "racers": [
                {"provider_id": "holder", "label": "H1"},
                {"provider_id": "holder", "label": "H2"}
            ]
        }
    });
    let start_resp: Value =
        serde_json::from_str(&dispatch_json_rpc(engine.as_ref(), &cancel_req.to_string()).await)
            .expect("json");
    let held_race: RaceSnapshot =
        serde_json::from_value(start_resp["result"].clone()).expect("RaceSnapshot");

    // Wait until both racers have entered RunningTools and are blocked on Notify.
    timeout(Duration::from_secs(3), async {
        loop {
            match rx.recv().await {
                Some(EngineStreamEvent::RaceUpdated { race })
                    if race.id == held_race.id
                        && race.racers.iter().all(|r| {
                            matches!(r.live_phase, Some(LiveThreadPhase::RunningTools { .. }))
                        }) =>
                {
                    break;
                }
                Some(_) => continue,
                None => panic!("event stream closed waiting for held racers"),
            }
        }
    })
    .await
    .expect("held racers started");

    let cancel_rpc = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "session.cancel_race",
        "params": { "race_id": held_race.id }
    });
    let cancel_resp: Value =
        serde_json::from_str(&dispatch_json_rpc(engine.as_ref(), &cancel_rpc.to_string()).await)
            .expect("json");
    let cancelled: RaceSnapshot =
        serde_json::from_value(cancel_resp["result"].clone()).expect("cancelled RaceSnapshot");
    assert_eq!(cancelled.status, RaceStatus::Cancelled);

    // Keep mode preserves all worktrees without modifying base.
    let kept_started = engine
        .start_race(StartRaceRequest {
            parent_thread_id: main_tid,
            prompt: "keep worktrees".into(),
            racers: vec![
                RacerSpec {
                    provider_id: Some("keeper".into()),
                    ..Default::default()
                },
                RacerSpec {
                    provider_id: Some("keeper".into()),
                    ..Default::default()
                },
            ],
        })
        .await
        .expect("start keep race");
    wait_for_race_status(&mut rx, &kept_started.id, RaceStatus::Ready).await;

    let kept_res = engine
        .resolve_race_winner(ResolveRaceWinnerRequest {
            race_id: kept_started.id,
            winner_thread_id: kept_started.racers[0].thread_id,
            mode: RaceResolutionMode::Keep,
            allow_dirty_target: false,
            prune_losers: false,
        })
        .await
        .expect("resolve Keep");
    assert_eq!(kept_res.race.status, RaceStatus::Resolved);
    assert_eq!(
        kept_res.race.resolution_mode,
        Some(RaceResolutionMode::Keep)
    );
    for r in &kept_res.race.racers {
        assert_eq!(r.status, RacerStatus::Kept);
        assert!(Path::new(r.worktree_path.as_ref().unwrap()).is_dir());
    }
    assert_eq!(
        std::fs::read_to_string(repo.join("README.md")).unwrap(),
        "base line\n"
    );

    // Verify list_races RPC lists all races.
    let list_resp: Value = serde_json::from_str(
        &dispatch_json_rpc(
            engine.as_ref(),
            r#"{"jsonrpc":"2.0","id":3,"method":"session.list_races","params":{}}"#,
        )
        .await,
    )
    .expect("json");
    let listed: Vec<RaceSnapshot> =
        serde_json::from_value(list_resp["result"].clone()).expect("list_races result");
    assert_eq!(listed.len(), 2);

    // Verify stale daemon -32601 fallback for session.list_races on UnixSocketEngineClient & EngineClientPort.
    let sock = temp.path().join("stale_race_daemon.sock");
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
    let races = RaceUseCasePort::list_races(&client)
        .await
        .expect("-32601 must degrade cleanly to empty list on socket client");
    assert!(races.is_empty());

    let port = EngineClientPort::new_with_mode_and_prefs(
        client,
        InitialSessionMode::Agent,
        Arc::new(LazyPrefsRepository::for_path(None)),
    );
    let tui_races = TuiEnginePort::list_races(&port)
        .await
        .expect("-32601 must degrade cleanly on TuiEnginePort::list_races");
    assert!(tui_races.is_empty());

    server.abort();
    engine.shutdown().await;
}
