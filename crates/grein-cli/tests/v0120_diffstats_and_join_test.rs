use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use grein_cli::bootstrap::open_engine_with_config;
use grein_cli::engine::{
    AcpBackendConfig, AgentTurnPort, ShellUseCasePort, ThreadUseCasePort, WorktreeUseCasePort,
};
use grein_core::blackboard::DecisionLandmark;
use grein_core::port::dto::EngineStreamEvent;
use grein_workspace::git_status::inspect_git_status;
use tokio::time::timeout;

static PATH_LOCK: Mutex<()> = Mutex::new(());

fn run_git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .status()
        .expect("execute git");
    assert!(status.success(), "git {args:?} failed");
}

fn init_git_repo(dir: &Path) -> PathBuf {
    fs::create_dir_all(dir).expect("mkdir repo");
    run_git(dir, &["init", "-b", "main"]);
    run_git(dir, &["config", "user.name", "Grein Test"]);
    run_git(dir, &["config", "user.email", "test@grein.dev"]);
    fs::write(dir.join("README.md"), "line1\nline2\n").expect("write README");
    run_git(dir, &["add", "."]);
    run_git(dir, &["commit", "-m", "Initial commit"]);
    fs::canonicalize(dir).expect("canon repo")
}

fn fake_acp_config(cwd: &Path) -> AcpBackendConfig {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_acp_server.py");
    assert!(script.exists(), "missing {}", script.display());
    AcpBackendConfig {
        command: "python3".to_string(),
        args: vec![script.to_string_lossy().into_owned()],
        auth_method: Some("oauth-personal".to_string()),
        cwd: cwd.to_path_buf(),
    }
}

struct PathGuard {
    prev: Option<OsString>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl PathGuard {
    fn prepend(dir: &Path) -> Self {
        let lock = PATH_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var_os("PATH");
        let mut new_path = OsString::from(dir.as_os_str());
        if let Some(ref existing) = prev {
            new_path.push(":");
            new_path.push(existing);
        }
        std::env::set_var("PATH", &new_path);
        Self { prev, _lock: lock }
    }
}

impl Drop for PathGuard {
    fn drop(&mut self) {
        match self.prev.take() {
            Some(v) => std::env::set_var("PATH", v),
            None => std::env::remove_var("PATH"),
        }
    }
}

#[test]
fn clean_repo_skips_git_diff_numstat_and_dirty_repo_parses_line_counts() {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo = init_git_repo(&temp.path().join("repo"));

    let path_var = std::env::var_os("PATH").expect("PATH env var");
    let real_git_path = std::env::split_paths(&path_var)
        .map(|dir| dir.join("git"))
        .find(|p| p.is_file())
        .expect("locate real git on PATH")
        .to_string_lossy()
        .into_owned();

    let shim_dir = temp.path().join("shim");
    fs::create_dir_all(&shim_dir).expect("mkdir shim");
    let log_file = temp.path().join("git_calls.log");
    let shim_git = shim_dir.join("git");
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"{}\"\nexec \"{}\" \"$@\"\n",
        log_file.display(),
        real_git_path
    );
    let mut writer = Command::new("/bin/sh")
        .args(["-c", "cat > \"$1\" && chmod 0755 \"$1\"", "sh"])
        .arg(&shim_git)
        .stdin(Stdio::piped())
        .spawn()
        .expect("spawn git shim writer");
    writer
        .stdin
        .take()
        .expect("shim writer stdin")
        .write_all(script.as_bytes())
        .expect("write git shim");
    let writer_status = writer.wait().expect("wait git shim writer");
    assert!(writer_status.success(), "git shim writer failed");

    let _path_guard = PathGuard::prepend(&shim_dir);

    let clean = inspect_git_status(&repo).expect("clean git status");
    assert_eq!(clean.dirty_count, 0);
    assert_eq!(clean.added_lines, 0);
    assert_eq!(clean.deleted_lines, 0);

    let clean_log = fs::read_to_string(&log_file).expect("read clean git log");
    assert!(
        !clean_log.contains("diff --numstat"),
        "clean repo must do zero git diff --numstat spawns, got:\n{clean_log}"
    );

    fs::write(&log_file, "").expect("reset log");
    // Modify README.md: delete 1 line (line2), add 3 lines -> +3 -1
    fs::write(repo.join("README.md"), "line1\na\nb\nc\n").expect("modify tracked file");

    let dirty = inspect_git_status(&repo).expect("dirty git status");
    assert_eq!(dirty.dirty_count, 1);
    assert_eq!(dirty.added_lines, 3);
    assert_eq!(dirty.deleted_lines, 1);

    let dirty_log = fs::read_to_string(&log_file).expect("read dirty git log");
    assert!(
        dirty_log.contains("diff --numstat HEAD"),
        "dirty repo must run git diff --numstat HEAD, got:\n{dirty_log}"
    );
}

#[tokio::test]
async fn thread_metadata_and_list_worktrees_surface_diff_stats_and_join_landmark_roundtrips() {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo = init_git_repo(&temp.path().join("repo"));
    let wt_dir = temp.path().join("wt-feat");
    run_git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "feat/join-stats",
            wt_dir.to_str().unwrap(),
        ],
    );
    let canon_wt = fs::canonicalize(&wt_dir).expect("canon wt");

    // Clean worktree initially -> 0/0
    let db_path = temp.path().join("session.db");
    let engine = Arc::new(
        open_engine_with_config(&db_path, repo.clone(), None).expect("open engine"),
    );
    let main = engine.ensure_main_thread().await.expect("ensure main");

    let branch = engine
        .fork_thread_with_title(Some(&main.thread_id), Some("feat-join"))
        .await
        .expect("fork branch");
    engine
        .switch_thread_worktree(&branch.thread_id, canon_wt.to_str().unwrap())
        .await
        .expect("switch worktree");

    // Dirty the worktree: replace 2 lines with 5 lines -> +5 -2
    fs::write(canon_wt.join("README.md"), "n1\nn2\nn3\nn4\nn5\n").expect("dirty wt");

    let meta = engine.thread_metadata().await.expect("thread_metadata");
    let branch_meta = meta
        .iter()
        .find(|m| m.thread_id == branch.thread_id)
        .expect("branch meta");
    assert_eq!(branch_meta.git_branch.as_deref(), Some("feat/join-stats"));
    assert_eq!(branch_meta.git_dirty, 1);
    assert_eq!(branch_meta.git_added, 5);
    assert_eq!(branch_meta.git_deleted, 2);

    let worktrees = engine.list_worktrees().await.expect("list_worktrees");
    let wt_entry = worktrees
        .iter()
        .find(|w| w.path == canon_wt.to_string_lossy())
        .expect("wt entry");
    assert_eq!(wt_entry.dirty_count, 1);
    assert_eq!(wt_entry.added_lines, 5);
    assert_eq!(wt_entry.deleted_lines, 2);

    // Join dirty branch -> ThreadMerged has source_title, git_branch, diff_stats and DecisionLandmark roundtrips
    let mut rx = engine.subscribe_tui_events();
    let merged = engine
        .merge_thread_with_summary(&branch.thread_id, None, Some("Implemented diff stats"))
        .await
        .expect("merge dirty branch");
    assert!(merged.merged);

    let mut merged_event = None;
    while let Ok(ev) = rx.try_recv() {
        if let EngineStreamEvent::ThreadMerged { .. } = ev {
            merged_event = Some(ev);
        }
    }
    assert_eq!(
        merged_event,
        Some(EngineStreamEvent::ThreadMerged {
            thread_id: branch.thread_id.clone(),
            target_thread_id: main.thread_id.clone(),
            summary: "Implemented diff stats".to_string(),
            source_title: Some("feat-join".to_string()),
            git_branch: Some("feat/join-stats".to_string()),
            diff_stats: Some((5, 2)),
        })
    );

    let main_transcript = engine
        .get_thread_transcript(&main.thread_id)
        .await
        .expect("main transcript");
    let landmark_entry = main_transcript
        .iter()
        .find(|t| t.content.contains("(+5 -2)"))
        .expect("landmark turn with diff stats");
    let parsed =
        DecisionLandmark::parse(&landmark_entry.content).expect("DecisionLandmark::parse");
    assert_eq!(parsed.source_thread_id, branch.thread_id);
    assert_eq!(parsed.source_topic, "feat-join");
    assert_eq!(parsed.diff_stats, Some((5, 2)));
    assert_eq!(parsed.summary, "Implemented diff stats");
}

#[tokio::test]
async fn prompt_completed_and_shell_command_emit_background_thread_metadata_updated() {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo = init_git_repo(&temp.path().join("repo"));
    let db_path = temp.path().join("acp.db");
    let cfg = fake_acp_config(&repo);
    let engine = Arc::new(
        open_engine_with_config(&db_path, repo.clone(), Some(cfg)).expect("open engine"),
    );

    let main = engine.ensure_main_thread().await.expect("ensure main");
    let mut rx = engine.subscribe_tui_events();

    // Dirty the repo before prompt completes so ThreadMetadataUpdated carries +3 -1
    fs::write(repo.join("README.md"), "line1\nx\ny\nz\n").expect("modify README");

    engine
        .send_turn_for_thread(&main.thread_id, "hello")
        .await
        .expect("send turn");

    let mut saw_turn_completed = false;
    let mut saw_meta_after_turn = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        match timeout(Duration::from_millis(250), rx.recv()).await {
            Ok(Some(EngineStreamEvent::TurnCompleted { ref thread_id, .. }))
                if thread_id == &main.thread_id =>
            {
                saw_turn_completed = true;
            }
            Ok(Some(EngineStreamEvent::ThreadMetadataUpdated { ref meta }))
                if saw_turn_completed =>
            {
                if meta.iter().any(|m| {
                    m.thread_id == main.thread_id && m.git_added == 3 && m.git_deleted == 1
                }) {
                    saw_meta_after_turn = true;
                    break;
                }
            }
            Ok(Some(_)) => {}
            _ => {}
        }
    }
    assert!(saw_turn_completed, "expected TurnCompleted");
    assert!(
        saw_meta_after_turn,
        "expected ThreadMetadataUpdated after PromptCompleted with updated diff stats"
    );

    // Now run a shell command that modifies README.md again and verify ThreadMetadataUpdated refreshes
    let mut rx2 = engine.subscribe_tui_events();
    let res = engine
        .run_shell_command(&main.thread_id, "printf 'only-one-line\\n' > README.md")
        .await
        .expect("run_shell_command");
    assert_eq!(res.exit_code, 0);

    let mut saw_meta_after_shell = false;
    let deadline2 = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline2 {
        match timeout(Duration::from_millis(250), rx2.recv()).await {
            Ok(Some(EngineStreamEvent::ThreadMetadataUpdated { ref meta })) => {
                if meta.iter().any(|m| {
                    m.thread_id == main.thread_id && m.git_added == 1 && m.git_deleted == 2
                }) {
                    saw_meta_after_shell = true;
                    break;
                }
            }
            Ok(Some(_)) => {}
            _ => {}
        }
    }
    assert!(
        saw_meta_after_shell,
        "expected ThreadMetadataUpdated after run_shell_command"
    );
}
