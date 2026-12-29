use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use grein_acp::{
    AcpConfigOption, AcpInitializeResult, AcpMcpServer, AcpPermissionOption,
    AcpSessionCapabilities, AcpSessionInfo, AcpSessionSummary, AcpSpawnConfig, AgentDriver,
    AgentDriverError, AgentDriverFactory, DriverEvent,
};
use grein_core::model::{AuthorRole, ConversationNode, RaceId, ThreadId};
use grein_core::port::dto::{
    RaceResolutionMode, RaceSnapshot, RaceStatus, RacerSnapshot, RacerStatus,
    ResolveRaceWinnerRequest, SideQuestionContextMode,
};
use grein_core::storage::sqlite::SqliteStorage;
use tokio::sync::{mpsc, Notify};

use super::super::ports::{AgentTurnPort, TerminalPtyUseCasePort, ThreadUseCasePort};
use super::super::types::{parse_typed_id, AcpBackendConfig, EngineError};
use super::listener_meta::{LISTENER_CANCEL_ACK_TIMEOUT, PERMISSION_CANCEL_TIMEOUT};
use super::providers::ACP_SESSION_RPC_TIMEOUT;
use super::{ActiveAcpSession, EngineDependencies, InProcessEngine};

#[derive(Default)]
struct FakeDriverState {
    closed_sessions: Vec<String>,
    hang_list_sessions: bool,
    hang_new_session: bool,
    hang_fork_session: bool,
    hang_send_prompt: bool,
    hang_respond_permission: bool,
    emit_permission_on_prompt: bool,
    hang_set_config: bool,
    set_config_entered: Option<Arc<Notify>>,
    permission_entered: Option<Arc<Notify>>,
}

struct BugscanFakeDriver {
    supports_list: bool,
    supports_fork: bool,
    state: Arc<Mutex<FakeDriverState>>,
}

#[async_trait]
impl AgentDriver for BugscanFakeDriver {
    fn is_running(&self) -> bool {
        true
    }

    async fn initialize(&self) -> Result<AcpInitializeResult, AgentDriverError> {
        Ok(AcpInitializeResult {
            protocol_version: 1,
            session_capabilities: AcpSessionCapabilities {
                list: self.supports_list,
                fork: self.supports_fork,
                ..Default::default()
            },
            ..Default::default()
        })
    }

    async fn authenticate(&self, _method_id: &str) -> Result<(), AgentDriverError> {
        Ok(())
    }

    async fn new_session(
        &self,
        cwd: &Path,
        system_prompt_append: Option<&str>,
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        self.new_session_with_mcp(cwd, system_prompt_append, &[])
            .await
    }

    async fn new_session_with_mcp(
        &self,
        _cwd: &Path,
        _system_prompt_append: Option<&str>,
        _mcp_servers: &[AcpMcpServer],
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        if self.state.lock().unwrap().hang_new_session {
            std::future::pending::<()>().await;
        }
        Ok(AcpSessionInfo {
            session_id: "bugscan-sid-1".to_string(),
            ..Default::default()
        })
    }

    async fn list_sessions(
        &self,
        _cwd: Option<&Path>,
    ) -> Result<Vec<AcpSessionSummary>, AgentDriverError> {
        if self.state.lock().unwrap().hang_list_sessions {
            std::future::pending::<()>().await;
        }
        Ok(Vec::new())
    }

    async fn fork_session(
        &self,
        _session_id: &str,
        _cwd: &Path,
        _mcp_servers: &[AcpMcpServer],
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        if self.state.lock().unwrap().hang_fork_session {
            std::future::pending::<()>().await;
        }
        Ok(AcpSessionInfo {
            session_id: "bugscan-fork-1".to_string(),
            ..Default::default()
        })
    }

    async fn send_prompt(
        &self,
        session_id: &str,
        _prompt: &str,
    ) -> Result<mpsc::UnboundedReceiver<DriverEvent>, AgentDriverError> {
        let (hang, emit_perm) = {
            let st = self.state.lock().unwrap();
            (st.hang_send_prompt, st.emit_permission_on_prompt)
        };
        if hang {
            std::future::pending::<()>().await;
        }
        let (tx, rx) = mpsc::unbounded_channel();
        if emit_perm {
            let _ = tx.send(DriverEvent::PermissionRequested {
                request_id: serde_json::json!(99),
                session_id: session_id.to_string(),
                tool_call_id: "tc-99".to_string(),
                tool_name: "bash".to_string(),
                title: "bash".to_string(),
                args: serde_json::json!({}),
                kind: None,
                claude_tool_name: None,
                options: Vec::<AcpPermissionOption>::new(),
            });
        }
        Ok(rx)
    }

    async fn set_config_option(
        &self,
        _session_id: &str,
        _config_id: &str,
        _value: &str,
    ) -> Result<Vec<AcpConfigOption>, AgentDriverError> {
        let (hang, notify) = {
            let st = self.state.lock().unwrap();
            (st.hang_set_config, st.set_config_entered.clone())
        };
        if let Some(n) = notify {
            n.notify_one();
        }
        if hang {
            std::future::pending::<()>().await;
        }
        Ok(Vec::new())
    }

    async fn cancel_session(&self, _session_id: &str) -> Result<(), AgentDriverError> {
        Ok(())
    }

    async fn close_session(&self, session_id: &str) -> Result<(), AgentDriverError> {
        self.state
            .lock()
            .unwrap()
            .closed_sessions
            .push(session_id.to_string());
        Ok(())
    }

    async fn respond_permission(
        &self,
        _request_id: serde_json::Value,
        _option_id: Option<&str>,
    ) -> Result<(), AgentDriverError> {
        let (hang, notify) = {
            let st = self.state.lock().unwrap();
            (st.hang_respond_permission, st.permission_entered.clone())
        };
        if let Some(n) = notify {
            n.notify_one();
        }
        if hang {
            std::future::pending::<()>().await;
        }
        Ok(())
    }

    fn subscribe_session(&self, _session_id: &str) -> mpsc::UnboundedReceiver<DriverEvent> {
        mpsc::unbounded_channel().1
    }

    async fn shutdown(&self) -> Result<(), AgentDriverError> {
        Ok(())
    }
}

struct BugscanFakeFactory {
    driver: Arc<BugscanFakeDriver>,
}

#[async_trait]
impl AgentDriverFactory for BugscanFakeFactory {
    async fn spawn(
        &self,
        _config: &AcpSpawnConfig,
    ) -> Result<Arc<dyn AgentDriver>, AgentDriverError> {
        Ok(Arc::clone(&self.driver) as Arc<dyn AgentDriver>)
    }
}

fn make_engine_with_driver(driver: Arc<BugscanFakeDriver>) -> InProcessEngine {
    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory"));
    let cfg = AcpBackendConfig {
        command: "fake-acp".to_string(),
        args: Vec::new(),
        auth_method: None,
        cwd: std::path::PathBuf::from("/tmp"),
    };
    let mut deps =
        EngineDependencies::for_storage(storage, std::path::PathBuf::from("/tmp"), Some(cfg));
    deps.agent_factory = Arc::new(BugscanFakeFactory { driver });
    InProcessEngine::with_dependencies(deps).expect("engine")
}

#[tokio::test(start_paused = true)]
async fn merge_thread_times_out_wedged_prepare_solicited_and_invalidates_session() {
    let driver = Arc::new(BugscanFakeDriver {
        supports_list: true,
        supports_fork: true,
        state: Arc::new(Mutex::new(FakeDriverState::default())),
    });
    let engine = make_engine_with_driver(driver);
    let parent = engine.ensure_main_thread().await.expect("parent");
    let child = engine
        .fork_thread(Some(&parent.thread_id))
        .await
        .expect("child");

    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
    let _wedged_listener = tokio::spawn(async move {
        while let Some(_cmd) = cmd_rx.recv().await {
            std::future::pending::<()>().await;
        }
    });
    {
        let mut st = engine.runtime.lock().unwrap();
        st.active_acp_sessions.insert(
            parent.thread_id.clone(),
            ActiveAcpSession {
                provider_id: "default".into(),
                driver_scope_key: "default".into(),
                session_id: "wedged-parent-sid".into(),
                driver_gen: 1,
                supports_image_prompts: false,
                model: None,
                mode: None,
                effort: None,
                config_options: Vec::new(),
                available_commands: Vec::new(),
                commands_settled: true,
                has_legacy_model: false,
                has_legacy_mode: false,
                pending_landmarks: Vec::new(),
                plan_entries: Vec::new(),
                context_usage: None,
                cmd_tx,
                commands_notify: Arc::new(Notify::new()),
                listener_handle: None,
            },
        );
    }

    let _ = tokio::time::timeout(
        LISTENER_CANCEL_ACK_TIMEOUT + Duration::from_secs(2),
        engine.thread_service.merge_thread_with_summary(
            &child.thread_id,
            Some(&parent.thread_id),
            Some("merged"),
        ),
    )
    .await
    .expect("merge must not hang on wedged PrepareSolicited")
    .expect("merge completes after invalidating wedged session");

    let st = engine.runtime.lock().unwrap();
    assert!(
        !st.active_acp_sessions.contains_key(&parent.thread_id),
        "wedged parent ACP session must be invalidated on PrepareSolicited timeout"
    );
}

#[tokio::test]
async fn set_thread_cwd_and_pty_resize_canonicalize_uppercase_thread_id() {
    let engine = InProcessEngine::in_memory().expect("in_memory");
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let upper = tid.0.to_string().to_ascii_uppercase();
    let canonical = tid.0.to_string();

    let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
    {
        let mut st = engine.runtime.lock().unwrap();
        st.active_acp_sessions.insert(
            canonical.clone(),
            ActiveAcpSession {
                provider_id: "default".into(),
                driver_scope_key: "default".into(),
                session_id: "sid-canon".into(),
                driver_gen: 1,
                supports_image_prompts: false,
                model: Some("m".into()),
                mode: None,
                effort: None,
                config_options: Vec::new(),
                available_commands: Vec::new(),
                commands_settled: true,
                has_legacy_model: false,
                has_legacy_mode: false,
                pending_landmarks: Vec::new(),
                plan_entries: Vec::new(),
                context_usage: None,
                cmd_tx,
                commands_notify: Arc::new(Notify::new()),
                listener_handle: None,
            },
        );
    }

    let tmp = tempfile::tempdir().expect("tempdir");
    let _ = tokio::time::timeout(
        Duration::from_secs(3),
        engine
            .thread_service
            .set_thread_cwd(&upper, tmp.path().to_str().unwrap()),
    )
    .await
    .expect("timeout")
    .expect("set_thread_cwd");

    assert!(
        !engine
            .runtime
            .lock()
            .unwrap()
            .active_acp_sessions
            .contains_key(&canonical),
        "set_thread_cwd with non-canonical thread_id must reset canonical active_acp_sessions entry"
    );

    let term = engine
        .create_terminal(None, Some("T"), tmp.path().to_str(), 24, 80)
        .await
        .expect("create_terminal");
    let term_tid: ThreadId = parse_typed_id(&term.thread_id).expect("term tid");
    let term_canon = term_tid.0.to_string();
    let term_upper = term_canon.to_ascii_uppercase();
    let _ = engine.runtime.teardown_active_pty(&term_canon, true).await;

    tokio::time::timeout(
        Duration::from_secs(3),
        engine.pty_resize(&term_upper, 40, 120),
    )
    .await
    .expect("timeout")
    .expect("pty_resize");

    let pending = engine.runtime.pending_pty_sizes.lock().unwrap();
    assert_eq!(
        pending.get(&term_canon).copied(),
        Some((40, 120)),
        "pty_resize must store pending size under canonical thread_id"
    );
}

#[tokio::test]
async fn resolve_apply_commits_resolved_when_parent_thread_missing() {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).expect("mkdir");
    for args in [
        vec!["init"],
        vec!["config", "user.name", "Grein Test"],
        vec!["config", "user.email", "test@grein.dev"],
    ] {
        assert!(std::process::Command::new("git")
            .args(&args)
            .current_dir(&repo_dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .status()
            .expect("git")
            .success());
    }
    std::fs::write(repo_dir.join("a.txt"), "base\n").expect("write");
    for args in [vec!["add", "."], vec!["commit", "-m", "base"]] {
        assert!(std::process::Command::new("git")
            .args(&args)
            .current_dir(&repo_dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .status()
            .expect("git")
            .success());
    }

    let winner_wt = temp.path().join("winner");
    assert!(std::process::Command::new("git")
        .args(["worktree", "add", "-b", "winner"])
        .arg(&winner_wt)
        .current_dir(&repo_dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .status()
        .expect("git worktree add")
        .success());
    std::fs::write(winner_wt.join("a.txt"), "winner\n").expect("write winner");
    for args in [vec!["add", "."], vec!["commit", "-m", "winner"]] {
        assert!(std::process::Command::new("git")
            .args(&args)
            .current_dir(&winner_wt)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .status()
            .expect("git")
            .success());
    }

    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory"));
    let root = ConversationNode::new_root(AuthorRole::System, "");
    storage.insert_node(&root).expect("node");
    let parent_tid = storage
        .create_thread_with_title(root.id, grein_core::model::AnchorId::new_v7(), "Parent")
        .expect("parent thread");
    let winner_tid = storage
        .create_thread_with_title(root.id, grein_core::model::AnchorId::new_v7(), "Winner")
        .expect("winner thread");
    let race_id = RaceId::new_v7();
    let race = RaceSnapshot {
        id: race_id,
        parent_thread_id: parent_tid,
        fork_node_id: root.id,
        prompt: "p".into(),
        workspace_root: repo_dir.to_string_lossy().into_owned(),
        base_cwd: repo_dir.to_string_lossy().into_owned(),
        base_ref: None,
        base_branch: Some("main".into()),
        base_dirty: false,
        status: RaceStatus::Ready,
        winner_thread_id: None,
        resolution_mode: None,
        created_at_ms: 1,
        resolved_at_ms: None,
        racers: vec![RacerSnapshot {
            slot: 0,
            thread_id: winner_tid,
            provider_id: Some("default".into()),
            model_override: None,
            effort_override: None,
            label: Some("W".into()),
            worktree_path: Some(winner_wt.to_string_lossy().into_owned()),
            branch_name: None,
            status: RacerStatus::Completed,
            live_phase: None,
            started_at_ms: Some(1),
            ended_at_ms: Some(2),
            elapsed_ms: Some(1),
            files_changed: 1,
            insertions: 1,
            deletions: 1,
            input_tokens: 0,
            output_tokens: 0,
            preflight: None,
            error: None,
        }],
    };
    storage.upsert_race(&race).expect("upsert_race");

    storage.delete_thread(parent_tid).expect("delete parent");
    let deps = EngineDependencies::for_storage(storage, repo_dir.clone(), None);
    let engine = InProcessEngine::with_dependencies(deps).expect("engine");
    engine.runtime.race_coordinator.upsert_and_emit(race);

    let res = tokio::time::timeout(
        Duration::from_secs(5),
        engine
            .race_service
            .resolve_race_winner(ResolveRaceWinnerRequest {
                race_id,
                winner_thread_id: winner_tid,
                mode: RaceResolutionMode::Apply,
                allow_dirty_target: true,
                prune_losers: true,
            }),
    )
    .await
    .expect("timeout")
    .expect("resolve_apply must succeed even if parent thread was deleted");
    assert_eq!(res.race.status, RaceStatus::Resolved);
}

#[tokio::test(start_paused = true)]
async fn list_sessions_and_side_question_rpcs_time_out_cleanly() {
    let list_driver = Arc::new(BugscanFakeDriver {
        supports_list: true,
        supports_fork: true,
        state: Arc::new(Mutex::new(FakeDriverState {
            hang_list_sessions: true,
            ..Default::default()
        })),
    });
    let engine = make_engine_with_driver(list_driver);
    let main = engine.ensure_main_thread().await.expect("main");
    let err = tokio::time::timeout(
        ACP_SESSION_RPC_TIMEOUT + Duration::from_secs(2),
        engine
            .agent_session_service
            .list_agent_sessions(&main.thread_id, None),
    )
    .await
    .expect("list_sessions must not hang forever")
    .expect_err("hung list_sessions must time out");
    assert!(
        matches!(err, EngineError::Transport(ref m) if m.contains("timed out")),
        "unexpected error: {err:?}"
    );

    let sq_driver = Arc::new(BugscanFakeDriver {
        supports_list: true,
        supports_fork: true,
        state: Arc::new(Mutex::new(FakeDriverState {
            hang_new_session: true,
            ..Default::default()
        })),
    });
    let engine_sq = make_engine_with_driver(sq_driver);
    let err_sq = tokio::time::timeout(
        ACP_SESSION_RPC_TIMEOUT + Duration::from_secs(2),
        engine_sq.submit_side_question(
            None,
            Some("q-timeout-new"),
            "hi",
            SideQuestionContextMode::Ask,
            None,
        ),
    )
    .await
    .expect("side question new_session must not hang")
    .expect_err("hung new_session must time out");
    assert!(
        matches!(err_sq, EngineError::Transport(ref m) if m.contains("timed out")),
        "unexpected error: {err_sq:?}"
    );

    let perm_entered = Arc::new(Notify::new());
    let perm_state = Arc::new(Mutex::new(FakeDriverState {
        emit_permission_on_prompt: true,
        hang_respond_permission: true,
        permission_entered: Some(Arc::clone(&perm_entered)),
        ..Default::default()
    }));
    let perm_driver = Arc::new(BugscanFakeDriver {
        supports_list: true,
        supports_fork: false,
        state: Arc::clone(&perm_state),
    });
    let engine_perm = make_engine_with_driver(perm_driver);
    let dispatched = engine_perm
        .submit_side_question(
            None,
            Some("q-perm"),
            "hi",
            SideQuestionContextMode::Ask,
            None,
        )
        .await
        .expect("dispatch");
    tokio::time::timeout(Duration::from_secs(2), perm_entered.notified())
        .await
        .expect("forwarder must call respond_permission");
    tokio::time::advance(PERMISSION_CANCEL_TIMEOUT + Duration::from_millis(200)).await;
    tokio::task::yield_now().await;
    tokio::task::yield_now().await;
    engine_perm
        .close_side_question(None, &dispatched.acp_session_id)
        .await
        .expect("close");
}

#[tokio::test]
async fn partial_session_guard_closes_session_when_dropped_armed() {
    let set_config_entered = Arc::new(Notify::new());
    let state = Arc::new(Mutex::new(FakeDriverState {
        hang_set_config: true,
        set_config_entered: Some(Arc::clone(&set_config_entered)),
        ..Default::default()
    }));
    let driver = Arc::new(BugscanFakeDriver {
        supports_list: false,
        supports_fork: false,
        state: Arc::clone(&state),
    });
    let engine = make_engine_with_driver(driver);
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    {
        let mut st = engine.runtime.lock().unwrap();
        st.pending_thread_config
            .entry(main.thread_id.clone())
            .or_default()
            .insert("model".into(), "claude-test".into());
    }
    let thread = engine.runtime.storage.get_thread(&tid).unwrap().unwrap();
    let provider = engine
        .runtime
        .driver_registry
        .resolve_runtime_for_thread(&thread, None)
        .unwrap()
        .unwrap();
    let cfg = provider.acp_config(&engine.runtime.cwd).unwrap();
    let (scope_key, prepared) = engine
        .runtime
        .prepare_profile_spawn_for_thread(&thread, &cfg)
        .await
        .unwrap();

    tokio::time::timeout(Duration::from_secs(3), async {
        let init_fut = Box::pin(engine.runtime.ensure_acp_session_for_thread(
            &provider,
            &cfg,
            &scope_key,
            &prepared,
            tid,
            &main.thread_id,
            thread.active_leaf_id,
            None,
            false,
        ));
        tokio::select! {
            _ = init_fut => panic!("init should have stayed parked in set_config_option"),
            _ = set_config_entered.notified() => {}
        }
    })
    .await
    .expect("timeout");

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if !state.lock().unwrap().closed_sessions.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("PartialSessionGuard::drop must close leaked ACP session");

    assert_eq!(state.lock().unwrap().closed_sessions, vec!["bugscan-sid-1"]);
}

#[tokio::test]
async fn close_side_question_does_not_grow_cancelled_qids_for_unknown_ids() {
    let engine = InProcessEngine::in_memory().expect("in_memory");
    for i in 0..32 {
        engine
            .close_side_question(None, &format!("unknown-qid-{i}"))
            .await
            .expect("close unknown");
    }
    assert_eq!(
        engine.side_question_service.cancelled_qids_len(),
        0,
        "unknown ids must not accumulate in cancelled_qids"
    );
}
