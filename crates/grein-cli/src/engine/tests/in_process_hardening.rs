use std::collections::VecDeque;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc as std_mpsc, Arc, Mutex};
use std::time::Duration;

use grein_core::model::ThreadId;
use grein_core::port::dto::{PtyScreenSnapshot, ShellCommandResult, TuiEngineEvent};
use grein_core::storage::sqlite::SqliteStorage;
use grein_workspace::driver::ShadowCopyIsolator;
use grein_workspace::port::{PtySpawnerPort, ShellExecutorPort, TerminalPtyHandle};
use tokio::time::timeout;

use super::super::types::parse_typed_id;
use super::super::{
    AcpBackendConfig, AgentTurnPort, EngineDependencies, EngineError, InProcessEngine,
    ShellUseCasePort, TerminalPtyUseCasePort, ThreadUseCasePort, WorktreeUseCasePort,
};
use super::write_executable_script;

fn init_git_repo(dir: &std::path::Path) {
    let run = |args: &[&str]| {
        let status = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .status()
            .expect("git");
        assert!(status.success(), "git failed: {args:?}");
    };
    run(&["init"]);
    run(&["config", "user.name", "Grein Test"]);
    run(&["config", "user.email", "test@grein.dev"]);
    std::fs::write(dir.join("README.md"), "base\n").expect("write README");
    run(&["add", "."]);
    run(&["commit", "-m", "initial"]);
}

#[tokio::test]
async fn test_acp_turns_validation_offline_terminal_and_shell_guards() {
    let temp = tempfile::tempdir().expect("tempdir");
    let db_path = temp.path().join("turns_guards.db");
    let engine = InProcessEngine::open_with_config(&db_path, temp.path().to_path_buf(), None)
        .expect("open");

    // Empty prompt rejected
    let main = engine.ensure_main_thread().await.expect("main");
    let err_empty = engine
        .send_turn_for_thread(&main.thread_id, "")
        .await
        .expect_err("empty prompt must fail");
    assert!(matches!(err_empty, EngineError::InvalidParams(_)));

    // Missing / invalid thread_id rejected
    assert!(matches!(
        engine.send_turn_for_thread("not-a-uuid", "hi").await,
        Err(EngineError::NotFound(_))
    ));
    assert!(matches!(
        engine
            .send_turn_for_thread("01930000-0000-7000-8000-000000000001", "hi")
            .await,
        Err(EngineError::NotFound(_))
    ));

    // Terminal thread prompt rejection
    let term = engine
        .create_terminal(Some(&main.thread_id), Some("term"), None, 24, 80)
        .await
        .expect("create terminal");
    let err_term = engine
        .send_turn_for_thread(&term.thread_id, "hi")
        .await
        .expect_err("terminal prompt must fail");
    assert!(matches!(err_term, EngineError::InvalidParams(msg) if msg.contains("terminal")));

    // Empty shell command rejected
    let err_shell = engine
        .run_shell_command(&main.thread_id, "   ")
        .await
        .expect_err("empty shell cmd must fail");
    assert!(matches!(err_shell, EngineError::InvalidParams(_)));

    // Offline send_turn when ONLY terminal thread exists -> rejects
    let term_only_engine = InProcessEngine::in_memory().expect("in_memory");
    let _only_term = term_only_engine
        .create_terminal(None, Some("only-term"), None, 24, 80)
        .await
        .expect("create terminal");
    let err_offline_term = term_only_engine
        .send_turn("hello")
        .await
        .expect_err("offline send_turn with only terminal must fail");
    assert!(matches!(
        err_offline_term,
        EngineError::InvalidParams(msg) if msg.contains("terminal")
    ));
}

#[tokio::test]
async fn test_acp_turns_submit_prompt_crash_and_driver_error_recovery() {
    let temp = tempfile::tempdir().expect("tempdir");
    let db_path = temp.path().join("submit_crash.db");
    let flag_crash_prompt = temp.path().join("crash_prompt.flag");
    std::fs::write(&flag_crash_prompt, "1").expect("flag");

    let script = r#"#!/bin/sh
while IFS= read -r line; do
    rest=${line#*\"id\":}; id=${rest%%,*}; id=${id%%\}*}
    case "$line" in
        *'"method":"initialize"'*)
            printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentInfo":{"name":"mock","version":"1.0"},"authMethods":[],"agentCapabilities":{}}}\n' "$id"
            ;;
        *'"method":"session/new"'*)
            printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"sess-p"}}\n' "$id"
            ;;
        *'"method":"session/prompt"'*)
            if [ -f "$GREIN_PROMPT_CRASH_FLAG" ]; then
                rm -f "$GREIN_PROMPT_CRASH_FLAG"
                exit 1
            fi
            if printf '%s' "$line" | grep -q "stream-err"; then
                printf '{"jsonrpc":"2.0","id":null,"error":{"code":-32000,"message":"async stream crash"}}\n'
                sleep 0.3
            else
                printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"sess-p","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"recovered"}}}}\n'
                printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id"
            fi
            ;;
    esac
done
"#;
    let wrapper = format!(
        "#!/bin/sh\nexport GREIN_PROMPT_CRASH_FLAG={:?}\n{}\n",
        flag_crash_prompt.to_string_lossy(),
        script.trim_start_matches("#!/bin/sh\n")
    );
    let script_path = write_executable_script(temp.path(), "prompt_crash.sh", &wrapper);
    let cfg = AcpBackendConfig {
        command: script_path.to_string_lossy().into_owned(),
        args: Vec::new(),
        auth_method: None,
        cwd: temp.path().to_path_buf(),
    };

    let engine = InProcessEngine::open_with_config(&db_path, temp.path().to_path_buf(), Some(cfg))
        .expect("open");
    let main = engine.ensure_main_thread().await.expect("main");

    // 1. Crashes during session/prompt -> submit_prompt fails or stream closes; dead driver invalidated.
    let err1 = engine
        .send_turn_for_thread(&main.thread_id, "first crashes")
        .await
        .expect_err("crash during prompt must fail");
    assert!(matches!(err1, EngineError::Transport(_)));

    // 2. Driver recovers and emits unsolicited DriverEvent::Error while session/prompt is open -> done_rx resolves early
    let err2 = timeout(
        Duration::from_secs(3),
        engine.send_turn_for_thread(&main.thread_id, "stream-err"),
    )
    .await
    .expect("timeout")
    .expect_err("stream error must fail turn");
    assert!(err2.to_string().contains("async stream crash"));

    // 3. Subsequent turn succeeds cleanly
    engine
        .send_turn_for_thread(&main.thread_id, "healthy turn")
        .await
        .expect("recovers cleanly");
    let transcript = engine
        .get_thread_transcript(&main.thread_id)
        .await
        .expect("transcript");
    assert_eq!(transcript.last().map(|t| t.content.as_str()), Some("recovered"));
}

#[tokio::test]
async fn test_acp_authenticate_failure_new_session_crash_and_config_guards() {
    let temp = tempfile::tempdir().expect("tempdir");

    // 1. Authenticate failure tears down driver
    let auth_fail_script = r#"#!/bin/sh
while IFS= read -r line; do
    rest=${line#*\"id\":}; id=${rest%%,*}; id=${id%%\}*}
    case "$line" in
        *'"method":"initialize"'*)
            printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentInfo":{"name":"mock","version":"1.0"},"authMethods":[{"id":"oauth-personal","name":"OAuth","description":""}],"agentCapabilities":{}}}\n' "$id"
            ;;
        *'"method":"authenticate"'*)
            printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32000,"message":"bad token"}}\n' "$id"
            ;;
    esac
done
"#;
    let auth_script = write_executable_script(temp.path(), "auth_fail.sh", auth_fail_script);
    let auth_cfg = AcpBackendConfig {
        command: auth_script.to_string_lossy().into_owned(),
        args: Vec::new(),
        auth_method: Some("oauth-personal".into()),
        cwd: temp.path().to_path_buf(),
    };
    let auth_engine = InProcessEngine::open_with_config(
        &temp.path().join("auth.db"),
        temp.path().to_path_buf(),
        Some(auth_cfg),
    )
    .expect("open auth");
    let auth_main = auth_engine.ensure_main_thread().await.expect("main");
    let auth_err = auth_engine
        .send_turn_for_thread(&auth_main.thread_id, "hi")
        .await
        .expect_err("auth failure must fail");
    assert!(auth_err.to_string().contains("ACP authenticate"));

    // 2. new_session crash invalidates dead driver + unsupported custom config option
    let new_sess_flag = temp.path().join("crash_new_sess.flag");
    std::fs::write(&new_sess_flag, "1").expect("flag");
    let cfg_script_body = format!(
        r#"#!/bin/sh
FLAG={:?}
while IFS= read -r line; do
    rest=${{line#*\"id\":}}; id=${{rest%%,*}}; id=${{id%%\}}*}}
    case "$line" in
        *'"method":"initialize"'*)
            printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":1,"agentInfo":{{"name":"mock","version":"1.0"}},"authMethods":[],"agentCapabilities":{{}}}}}}\n' "$id"
            ;;
        *'"method":"session/new"'*)
            if [ -f "$FLAG" ]; then
                rm -f "$FLAG"
                exit 1
            fi
            printf '{{"jsonrpc":"2.0","id":%s,"result":{{"sessionId":"sess-cfg","models":{{"currentModelId":"m1","availableModels":[{{"modelId":"m1","name":"M1"}},{{"modelId":"m2","name":"M2"}}]}},"modes":{{"currentModeId":"code","availableModes":[{{"id":"code","name":"Code"}},{{"id":"plan","name":"Plan"}}]}}}}}}\n' "$id"
            ;;
        *'"method":"session/set_config_option"'*)
            printf '{{"jsonrpc":"2.0","id":%s,"error":{{"code":-32601,"message":"method not found"}}}}\n' "$id"
            ;;
        *'"method":"session/set_model"'*)
            printf '{{"jsonrpc":"2.0","id":%s,"result":null}}\n' "$id"
            ;;
        *'"method":"session/set_mode"'*)
            printf '{{"jsonrpc":"2.0","id":%s,"result":null}}\n' "$id"
            ;;
    esac
done
"#,
        new_sess_flag.to_string_lossy()
    );
    let cfg_script = write_executable_script(temp.path(), "cfg_fail.sh", &cfg_script_body);
    let cfg = AcpBackendConfig {
        command: cfg_script.to_string_lossy().into_owned(),
        args: Vec::new(),
        auth_method: None,
        cwd: temp.path().to_path_buf(),
    };
    let engine = InProcessEngine::open_with_config(
        &temp.path().join("cfg.db"),
        temp.path().to_path_buf(),
        Some(cfg),
    )
    .expect("open cfg");
    let main = engine.ensure_main_thread().await.expect("main");

    // First call crashes during session/new -> invalidates dead driver slot
    let new_err = engine
        .agent_options(&main.thread_id)
        .await
        .expect_err("new_session crash must fail");
    assert!(new_err.to_string().contains("new_session"));

    // Second call spawns fresh driver and returns options
    let opts = engine
        .agent_options(&main.thread_id)
        .await
        .expect("recovers after new_session crash");
    assert_eq!(opts.config_options.len(), 2);

    // Unsupported custom option returns Protocol error (-32600)
    let custom_err = engine
        .set_agent_config(&main.thread_id, "thought_level", "high", false)
        .await
        .expect_err("unsupported custom option must error");
    assert!(
        matches!(custom_err, EngineError::Protocol(ref m) if m.contains("not supported")),
        "expected unsupported Protocol error, got {custom_err:?}"
    );

    // Legacy fallback for model & mode succeeds when set_config_option returns -32601
    let m_snap = engine
        .set_agent_config(&main.thread_id, "model", "m2", true)
        .await
        .expect("legacy set_model fallback");
    assert!(m_snap
        .config_options
        .iter()
        .any(|o| o.id == "model" && o.current_value == "m2"));
    let mode_snap = engine
        .set_agent_config(&main.thread_id, "mode", "plan", false)
        .await
        .expect("legacy set_mode fallback");
    assert!(mode_snap
        .config_options
        .iter()
        .any(|o| o.id == "mode" && o.current_value == "plan"));

    // Guards on agent_options / set_agent_config
    assert!(matches!(
        engine.agent_options("bad-tid").await,
        Err(EngineError::NotFound(_))
    ));
    let term = engine
        .create_terminal(Some(&main.thread_id), Some("term"), None, 24, 80)
        .await
        .expect("term");
    let term_opts = engine.agent_options(&term.thread_id).await.expect("term opts");
    assert!(term_opts.config_options.is_empty());

    assert!(matches!(
        engine.set_agent_config(&main.thread_id, " ", "val", false).await,
        Err(EngineError::InvalidParams(_))
    ));
    assert!(matches!(
        engine.set_agent_config(&main.thread_id, "model", "   ", false).await,
        Err(EngineError::InvalidParams(_))
    ));
    assert!(matches!(
        engine.set_agent_config("bad-tid", "model", "m1", false).await,
        Err(EngineError::NotFound(_))
    ));
    assert!(matches!(
        engine.set_agent_config(&term.thread_id, "model", "m1", false).await,
        Err(EngineError::InvalidParams(m)) if m.contains("terminal")
    ));

    // Offline engine agent_options & set_agent_config guards
    let offline = InProcessEngine::in_memory().expect("offline");
    let off_main = offline.ensure_main_thread().await.expect("off_main");
    let off_opts = offline.agent_options(&off_main.thread_id).await.expect("off opts");
    assert!(off_opts.config_options.is_empty());
    assert!(matches!(
        offline.set_agent_config(&off_main.thread_id, "model", "m1", false).await,
        Err(EngineError::Transport(_))
    ));
}

#[tokio::test]
async fn test_worktree_guards_non_git_legacy_reuse_and_subdir_cleanup() {
    let temp = tempfile::tempdir().expect("tempdir");
    let _xdg = crate::test_env::isolate_xdg(temp.path()).await;
    let canon_temp = std::fs::canonicalize(temp.path()).expect("canon temp");

    // 1. Non-git workspace error on ensure_thread_worktree
    let non_git = temp.path().join("plain_dir");
    std::fs::create_dir_all(&non_git).expect("mkdir non_git");
    let non_git_engine = InProcessEngine::open_with_config(
        &temp.path().join("nongit.db"),
        non_git,
        None,
    )
    .expect("open non_git");
    let ng_main = non_git_engine.ensure_main_thread().await.expect("main");
    let err_ng = non_git_engine
        .ensure_thread_worktree(&ng_main.thread_id)
        .await
        .expect_err("non-git workspace must reject ensure_thread_worktree");
    assert!(matches!(
        err_ng,
        EngineError::InvalidParams(ref m) if m.contains("not inside a git repository")
    ));

    // 2. Git repo: XDG worktree reuse + guards + subdir cleanup
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).expect("mkdir repo");
    init_git_repo(&repo);
    let canonical_repo = std::fs::canonicalize(&repo).expect("canonical");

    let engine = InProcessEngine::open_with_config(
        &temp.path().join("wt.db"),
        canonical_repo.clone(),
        None,
    )
    .expect("open");
    let main = engine.ensure_main_thread().await.expect("main");
    let branch = engine
        .fork_thread_with_title(Some(&main.thread_id), Some("legacy-branch"))
        .await
        .expect("fork");

    // Create a git worktree manually at the XDG worktree path `<data>/worktrees/<repo-key>/<tid>`
    struct RemoveDirGuard(std::path::PathBuf);
    impl Drop for RemoveDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let repo_worktrees_dir = grein_core::paths::worktrees_dir_for_repo(&canonical_repo);
    assert!(
        repo_worktrees_dir.starts_with(&canon_temp),
        "repo_worktrees_dir {} must stay isolated inside {}",
        repo_worktrees_dir.display(),
        canon_temp.display()
    );
    let _wt_cleanup_guard = RemoveDirGuard(repo_worktrees_dir.clone());
    let xdg_wt_dir = repo_worktrees_dir.join(&branch.thread_id);
    std::fs::create_dir_all(&repo_worktrees_dir).expect("mkdir worktrees");
    assert!(Command::new("git")
        .args(["worktree", "add", "-b", "legacy-wt"])
        .arg(&xdg_wt_dir)
        .current_dir(&canonical_repo)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .status()
        .expect("git worktree add")
        .success());
    let reused_path = engine
        .ensure_thread_worktree(&branch.thread_id)
        .await
        .expect("should reuse XDG worktree");
    assert_eq!(reused_path, std::fs::canonicalize(&xdg_wt_dir).unwrap().to_string_lossy());

    // Create a subdir inside the worktree and attach a terminal thread whose cwd is that subdir
    let sub_dir = std::path::PathBuf::from(&reused_path).join("nested/sub");
    std::fs::create_dir_all(&sub_dir).expect("mkdir subdir");
    let term_sub = engine
        .create_terminal(
            Some(&branch.thread_id),
            Some("Subdir Term"),
            Some(&sub_dir.to_string_lossy()),
            24,
            80,
        )
        .await
        .expect("term in subdir");

    // Also create a plain file & unregistered directory for switch/remove guard tests
    let plain_file = temp.path().join("plain.txt");
    std::fs::write(&plain_file, "x").expect("write file");
    let unregistered_dir = temp.path().join("unregistered");
    std::fs::create_dir_all(&unregistered_dir).expect("mkdir unregistered");

    // ensure_thread_worktree unknown thread
    assert!(matches!(
        engine.ensure_thread_worktree("bad-tid").await,
        Err(EngineError::NotFound(_))
    ));

    // switch_thread_worktree guards
    assert!(matches!(
        engine.switch_thread_worktree(&branch.thread_id, "  ").await,
        Err(EngineError::InvalidParams(_))
    ));
    assert!(matches!(
        engine.switch_thread_worktree("bad-tid", &reused_path).await,
        Err(EngineError::NotFound(_))
    ));
    assert!(matches!(
        engine
            .switch_thread_worktree(&branch.thread_id, "/nonexistent/grein_missing_wt")
            .await,
        Err(EngineError::InvalidParams(m)) if m.contains("does not exist")
    ));
    assert!(matches!(
        engine
            .switch_thread_worktree(&branch.thread_id, &plain_file.to_string_lossy())
            .await,
        Err(EngineError::InvalidParams(m)) if m.contains("not a directory")
    ));
    assert!(matches!(
        engine
            .switch_thread_worktree(&branch.thread_id, &unregistered_dir.to_string_lossy())
            .await,
        Err(EngineError::InvalidParams(m)) if m.contains("not a registered worktree")
    ));

    // worktree_diff_preview empty path guard
    assert!(matches!(
        engine.worktree_diff_preview("   ").await,
        Err(EngineError::InvalidParams(_))
    ));

    // remove_worktree guards
    assert!(matches!(
        engine.remove_worktree("  ", false).await,
        Err(EngineError::InvalidParams(_))
    ));
    assert!(matches!(
        engine.remove_worktree("/nonexistent/grein_missing_wt", false).await,
        Err(EngineError::InvalidParams(m)) if m.contains("unknown or missing")
    ));
    assert!(matches!(
        engine.remove_worktree(&unregistered_dir.to_string_lossy(), false).await,
        Err(EngineError::InvalidParams(m)) if m.contains("not a registered worktree")
    ));
    assert!(matches!(
        engine.remove_worktree(&canonical_repo.to_string_lossy(), false).await,
        Err(EngineError::InvalidParams(m)) if m.contains("primary")
    ));

    // Remove worktree -> resets both agent thread & subdir terminal thread back to repo_root
    let mut rx = engine.subscribe_tui_events();
    engine
        .remove_worktree(&reused_path, true)
        .await
        .expect("remove worktree with subdir terminal");
    assert!(!std::path::Path::new(&reused_path).exists());

    let meta = engine.thread_metadata().await.expect("meta");
    let term_meta = meta
        .iter()
        .find(|m| m.thread_id == term_sub.thread_id)
        .expect("term meta");
    assert_eq!(
        term_meta.cwd.as_deref(),
        Some(canonical_repo.to_string_lossy().as_ref())
    );
    let _ = timeout(Duration::from_millis(100), rx.recv()).await;
}

struct StubSequenceShellExecutor {
    responses: Mutex<VecDeque<ShellCommandResult>>,
}

impl ShellExecutorPort for StubSequenceShellExecutor {
    fn run_shell_command(
        &self,
        _cwd: &Path,
        command: &str,
        _timeout: Duration,
        _max_output_bytes: usize,
    ) -> io::Result<ShellCommandResult> {
        let mut res = self
            .responses
            .lock()
            .expect("lock responses")
            .pop_front()
            .expect("queued shell response");
        res.command = command.to_string();
        Ok(res)
    }
}

#[tokio::test]
async fn test_run_shell_command_surfaces_timeout_indicator_in_stderr() {
    let temp = tempfile::tempdir().expect("tempdir");
    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory storage"));
    let shell = Arc::new(StubSequenceShellExecutor {
        responses: Mutex::new(VecDeque::from([
            ShellCommandResult {
                command: String::new(),
                stdout: "partial out\n".to_string(),
                stderr: String::new(),
                exit_code: -1,
                timed_out: true,
            },
            ShellCommandResult {
                command: String::new(),
                stdout: String::new(),
                stderr: "err line\n".to_string(),
                exit_code: -1,
                timed_out: true,
            },
            ShellCommandResult {
                command: String::new(),
                stdout: String::new(),
                stderr: "  \r\n".to_string(),
                exit_code: -1,
                timed_out: true,
            },
            ShellCommandResult {
                command: String::new(),
                stdout: String::new(),
                stderr: "normal err\n".to_string(),
                exit_code: 1,
                timed_out: false,
            },
        ])),
    });
    let mut deps = EngineDependencies::for_storage(storage, temp.path().to_path_buf(), None);
    deps.shell = shell;
    let engine = InProcessEngine::with_dependencies(deps).expect("with_dependencies");
    let main = engine.ensure_main_thread().await.expect("main");
    let mut rx = engine.subscribe_tui_events();

    let res_empty = engine
        .run_shell_command(&main.thread_id, "sleep 60")
        .await
        .expect("timed out empty stderr");
    assert!(res_empty.timed_out);
    assert_eq!(res_empty.stderr, "[command timed out after 30s]");
    let ev_empty = timeout(Duration::from_secs(1), rx.recv())
        .await
        .expect("event timeout")
        .expect("event");
    assert!(matches!(
        ev_empty,
        TuiEngineEvent::ShellOutput { stderr, .. } if stderr == "[command timed out after 30s]"
    ));

    let res_non_empty = engine
        .run_shell_command(&main.thread_id, "sleep 60 && echo err >&2")
        .await
        .expect("timed out non-empty stderr");
    assert!(res_non_empty.timed_out);
    assert_eq!(
        res_non_empty.stderr,
        "err line\n[command timed out after 30s]"
    );
    let ev_non_empty = timeout(Duration::from_secs(1), rx.recv())
        .await
        .expect("event timeout")
        .expect("event");
    assert!(matches!(
        ev_non_empty,
        TuiEngineEvent::ShellOutput { stderr, .. }
            if stderr == "err line\n[command timed out after 30s]"
    ));

    let res_ws = engine
        .run_shell_command(&main.thread_id, "sleep 60")
        .await
        .expect("timed out whitespace stderr");
    assert_eq!(res_ws.stderr, "[command timed out after 30s]");
    let _ = timeout(Duration::from_secs(1), rx.recv()).await;

    let res_normal = engine
        .run_shell_command(&main.thread_id, "false")
        .await
        .expect("non-timeout stderr");
    assert!(!res_normal.timed_out);
    assert_eq!(res_normal.stderr, "normal err\n");
}

struct BlockingGate {
    started_tx: Mutex<Option<std_mpsc::Sender<()>>>,
    release_rx: Mutex<Option<std_mpsc::Receiver<()>>>,
}

impl BlockingGate {
    fn new() -> (Arc<Self>, std_mpsc::Receiver<()>, std_mpsc::Sender<()>) {
        let (started_tx, started_rx) = std_mpsc::channel();
        let (release_tx, release_rx) = std_mpsc::channel();
        (
            Arc::new(Self {
                started_tx: Mutex::new(Some(started_tx)),
                release_rx: Mutex::new(Some(release_rx)),
            }),
            started_rx,
            release_tx,
        )
    }

    fn enter_and_wait(&self) {
        if let Some(tx) = self.started_tx.lock().unwrap().take() {
            let _ = tx.send(());
        }
        if let Some(rx) = self.release_rx.lock().unwrap().take() {
            let _ = rx.recv_timeout(Duration::from_secs(5));
        }
    }
}

struct StubTerminalHandle {
    rows: u16,
    cols: u16,
    dropped_count: Arc<AtomicUsize>,
    drop_gate: Option<Arc<BlockingGate>>,
}

impl Drop for StubTerminalHandle {
    fn drop(&mut self) {
        if let Some(gate) = self.drop_gate.take() {
            gate.enter_and_wait();
        }
        self.dropped_count.fetch_add(1, Ordering::SeqCst);
    }
}

impl TerminalPtyHandle for StubTerminalHandle {
    fn write_bytes(&self, _bytes: &[u8]) -> io::Result<()> {
        Ok(())
    }

    fn resize(&self, _rows: u16, _cols: u16) -> io::Result<()> {
        Ok(())
    }

    fn scroll(&self, _delta: isize) -> usize {
        0
    }

    fn set_scrollback(&self, _offset: usize) -> usize {
        0
    }

    fn snapshot(&self) -> PtyScreenSnapshot {
        PtyScreenSnapshot {
            rows: self.rows,
            cols: self.cols,
            ..Default::default()
        }
    }

    fn restart_in_cwd(&self, _cwd: &Path) -> io::Result<Arc<dyn TerminalPtyHandle>> {
        Err(io::Error::other("unsupported in stub"))
    }

    fn is_exited(&self) -> bool {
        false
    }

    fn child_pid(&self) -> u32 {
        99999
    }

    fn live_cwd(&self) -> Option<PathBuf> {
        None
    }

    fn poll_os_cwd(&self) -> Option<String> {
        None
    }

    fn terminal_title(&self) -> Option<String> {
        None
    }
}

struct GatedPtySpawner {
    spawn_count: Arc<AtomicUsize>,
    dropped_count: Arc<AtomicUsize>,
    spawn_gate: Mutex<Option<Arc<BlockingGate>>>,
    drop_gate: Mutex<Option<Arc<BlockingGate>>>,
}

impl PtySpawnerPort for GatedPtySpawner {
    fn spawn_with_env(
        &self,
        _cwd: &Path,
        rows: u16,
        cols: u16,
        _shell: Option<&str>,
        _extra_env: &[(&str, &str)],
        _on_update: Arc<dyn Fn() + Send + Sync>,
    ) -> io::Result<Arc<dyn TerminalPtyHandle>> {
        if let Some(gate) = self.spawn_gate.lock().unwrap().take() {
            gate.enter_and_wait();
        }
        self.spawn_count.fetch_add(1, Ordering::SeqCst);
        let drop_gate = self.drop_gate.lock().unwrap().take();
        Ok(Arc::new(StubTerminalHandle {
            rows,
            cols,
            dropped_count: Arc::clone(&self.dropped_count),
            drop_gate,
        }))
    }
}

#[tokio::test]
async fn test_delete_thread_serializes_with_ensure_pty_session_no_pty_leak() {
    let temp = tempfile::tempdir().expect("tempdir");
    let db_path = temp.path().join("pty_delete_race.db");

    // Case A: ensure_pty_session wins turn lock and blocks in spawn_with_env while delete_thread arrives.
    let term_id = {
        let engine =
            InProcessEngine::open_with_config(&db_path, temp.path().to_path_buf(), None)
                .expect("open");
        let _main = engine.ensure_main_thread().await.expect("main");
        let term = engine
            .create_terminal(None, Some("Race Term A"), None, 24, 80)
            .await
            .expect("create");
        term.thread_id
    };

    let (spawn_gate, spawn_started_rx, spawn_release_tx) = BlockingGate::new();
    let spawn_count_a = Arc::new(AtomicUsize::new(0));
    let dropped_count_a = Arc::new(AtomicUsize::new(0));
    let spawner_a = Arc::new(GatedPtySpawner {
        spawn_count: Arc::clone(&spawn_count_a),
        dropped_count: Arc::clone(&dropped_count_a),
        spawn_gate: Mutex::new(Some(spawn_gate)),
        drop_gate: Mutex::new(None),
    });
    let storage_a = Arc::new(SqliteStorage::open(&db_path).expect("reopen storage"));
    let mut deps_a = EngineDependencies::for_storage(storage_a, temp.path().to_path_buf(), None);
    deps_a.pty_spawner = spawner_a;
    let engine_a = Arc::new(InProcessEngine::with_dependencies(deps_a).expect("engine_a"));

    let eng_snap = Arc::clone(&engine_a);
    let tid_snap = term_id.clone();
    let snap_task = tokio::spawn(async move { eng_snap.pty_snapshot(&tid_snap, 24, 80).await });

    tokio::task::spawn_blocking(move || {
        spawn_started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("spawn_with_env started")
    })
    .await
    .expect("join spawn_started");

    let eng_del = Arc::clone(&engine_a);
    let tid_del = term_id.clone();
    let mut del_task = tokio::spawn(async move { eng_del.delete_thread(&tid_del).await });

    // delete_thread must wait for the in-flight ensure_pty_session turn lock before completing.
    assert!(
        timeout(Duration::from_millis(80), &mut del_task)
            .await
            .is_err(),
        "delete_thread must serialize on thread turn lock while ensure_pty_session is spawning"
    );

    spawn_release_tx.send(()).expect("release spawn");
    timeout(Duration::from_secs(5), snap_task)
        .await
        .expect("snap timeout")
        .expect("snap join")
        .expect("snap ok");
    timeout(Duration::from_secs(5), del_task)
        .await
        .expect("del timeout")
        .expect("del join")
        .expect("del ok");

    assert_eq!(spawn_count_a.load(Ordering::SeqCst), 1);
    assert_eq!(
        dropped_count_a.load(Ordering::SeqCst),
        1,
        "newly spawned PTY must be dropped by serialized delete_thread"
    );
    assert!(
        !engine_a
            .runtime
            .active_pty_sessions
            .lock()
            .unwrap()
            .contains_key(&term_id),
        "deleted thread must not leave PTY in active_pty_sessions"
    );

    // Case B: delete_thread wins turn lock and blocks dropping old PTY while ensure_pty_session arrives.
    let (drop_gate, drop_started_rx, drop_release_tx) = BlockingGate::new();
    let spawn_count_b = Arc::new(AtomicUsize::new(0));
    let dropped_count_b = Arc::new(AtomicUsize::new(0));
    let spawner_b = Arc::new(GatedPtySpawner {
        spawn_count: Arc::clone(&spawn_count_b),
        dropped_count: Arc::clone(&dropped_count_b),
        spawn_gate: Mutex::new(None),
        drop_gate: Mutex::new(Some(drop_gate)),
    });
    let storage_b = Arc::new(SqliteStorage::in_memory().expect("in_memory"));
    let mut deps_b = EngineDependencies::for_storage(storage_b, temp.path().to_path_buf(), None);
    deps_b.pty_spawner = spawner_b;
    let engine_b = Arc::new(InProcessEngine::with_dependencies(deps_b).expect("engine_b"));
    let _main_b = engine_b.ensure_main_thread().await.expect("main_b");
    let term_b = engine_b
        .create_terminal(None, Some("Race Term B"), None, 24, 80)
        .await
        .expect("create_b");

    let eng_del_b = Arc::clone(&engine_b);
    let tid_del_b = term_b.thread_id.clone();
    let del_task_b = tokio::spawn(async move { eng_del_b.delete_thread(&tid_del_b).await });

    tokio::task::spawn_blocking(move || {
        drop_started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("drop started")
    })
    .await
    .expect("join drop_started");

    // active_pty_sessions is cleared and delete_thread holds turn lock while dropping old PTY.
    let eng_snap_b = Arc::clone(&engine_b);
    let tid_snap_b = term_b.thread_id.clone();
    let mut snap_task_b =
        tokio::spawn(async move { eng_snap_b.pty_snapshot(&tid_snap_b, 24, 80).await });

    assert!(
        timeout(Duration::from_millis(80), &mut snap_task_b)
            .await
            .is_err(),
        "pty_snapshot must wait for delete_thread turn lock"
    );

    drop_release_tx.send(()).expect("release drop");
    timeout(Duration::from_secs(5), del_task_b)
        .await
        .expect("del_b timeout")
        .expect("del_b join")
        .expect("del_b ok");
    let snap_res_b = timeout(Duration::from_secs(5), snap_task_b)
        .await
        .expect("snap_b timeout")
        .expect("snap_b join");
    assert!(
        matches!(snap_res_b, Err(EngineError::NotFound(_))),
        "ensure_pty_session must return NotFound after thread deleted under lock, got {snap_res_b:?}"
    );
    assert_eq!(
        spawn_count_b.load(Ordering::SeqCst),
        1,
        "ensure_pty_session must not spawn an orphaned PTY after thread deletion"
    );
    assert!(
        !engine_b
            .runtime
            .active_pty_sessions
            .lock()
            .unwrap()
            .contains_key(&term_b.thread_id)
    );
}

#[tokio::test]
async fn test_switch_thread_worktree_noop_in_nongit_shadow_workspace() {
    let temp = tempfile::tempdir().expect("tempdir");
    let _xdg = crate::test_env::isolate_xdg(temp.path()).await;

    let non_git_dir = temp.path().join("plain_ws");
    std::fs::create_dir_all(&non_git_dir).expect("mkdir plain_ws");
    std::fs::write(non_git_dir.join("note.txt"), "hello\n").expect("write file");

    let spawn_count = Arc::new(AtomicUsize::new(0));
    let dropped_count = Arc::new(AtomicUsize::new(0));
    let spawner = Arc::new(GatedPtySpawner {
        spawn_count: Arc::clone(&spawn_count),
        dropped_count,
        spawn_gate: Mutex::new(None),
        drop_gate: Mutex::new(None),
    });

    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory"));
    let mut deps = EngineDependencies::for_storage(storage, non_git_dir.clone(), None);
    deps.workspace = Arc::new(ShadowCopyIsolator::new());
    deps.pty_spawner = spawner;
    let engine = InProcessEngine::with_dependencies(deps).expect("engine");

    let main = engine.ensure_main_thread().await.expect("main");
    let main_tid: ThreadId = parse_typed_id(&main.thread_id).expect("main_tid");
    let agent_shadow = engine
        .ensure_thread_worktree(&main.thread_id)
        .await
        .expect("agent shadow");
    engine
        .runtime
        .storage
        .update_thread_acp_session_id(&main_tid, Some("sess-keep"))
        .expect("set acp_session_id");

    let term = engine
        .create_terminal(None, Some("Shadow Term"), None, 24, 80)
        .await
        .expect("create_terminal");
    let term_shadow = engine
        .ensure_thread_worktree(&term.thread_id)
        .await
        .expect("term shadow");
    let spawns_before = spawn_count.load(Ordering::SeqCst);

    let switched_term = engine
        .switch_thread_worktree(&term.thread_id, &term_shadow)
        .await
        .expect("noop terminal switch");
    assert_eq!(switched_term, term_shadow);
    assert_eq!(
        spawn_count.load(Ordering::SeqCst),
        spawns_before,
        "no-op switch on same non-git shadow dir must not respawn PTY"
    );

    let switched_agent = engine
        .switch_thread_worktree(&main.thread_id, &agent_shadow)
        .await
        .expect("noop agent switch");
    assert_eq!(switched_agent, agent_shadow);
    assert_eq!(
        engine
            .runtime
            .storage
            .get_thread(&main_tid)
            .expect("get_thread")
            .expect("thread")
            .acp_session_id
            .as_deref(),
        Some("sess-keep"),
        "no-op switch on same non-git shadow dir must not reset ACP session"
    );
}
