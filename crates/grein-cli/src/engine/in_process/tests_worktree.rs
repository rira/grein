use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use grein_core::storage::sqlite::SqliteStorage;
use grein_workspace::worktrees::DiscoveredWorktree;
use grein_workspace::RoutingWorkspaceIsolator;

use super::super::ports::{TerminalPtyUseCasePort, WorktreeUseCasePort};
use super::super::types::parse_typed_id;
use super::super::EngineError;
use super::{EngineDependencies, EngineRuntime, InProcessEngine};

fn init_git_repo(dir: &Path) -> PathBuf {
    std::fs::create_dir_all(dir).expect("mkdir repo");
    for args in [
        vec!["init"],
        vec!["config", "user.name", "Grein Test"],
        vec!["config", "user.email", "test@grein.dev"],
    ] {
        assert!(Command::new("git")
            .args(&args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .status()
            .expect("git")
            .success());
    }
    std::fs::write(dir.join("README.md"), "hello\n").expect("write");
    for args in [vec!["add", "."], vec!["commit", "-m", "init"]] {
        assert!(Command::new("git")
            .args(&args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .status()
            .expect("git")
            .success());
    }
    std::fs::canonicalize(dir).expect("canon repo")
}

#[test]
fn longest_matching_worktree_index_prefers_nested_shadow_over_outer_git_toplevel() {
    let outer = PathBuf::from("/outer");
    let nested_shadow = PathBuf::from("/outer/cache/shadows/ws/tid-1");
    let discovered = vec![
        DiscoveredWorktree {
            repo_root: outer.clone(),
            repo_name: "outer".to_string(),
            path: outer.clone(),
            branch: Some("main".to_string()),
            head_short: None,
            is_primary: true,
            is_detached: false,
            is_grein_managed: false,
            dirty_count: 0,
            added_lines: 0,
            deleted_lines: 0,
        },
        DiscoveredWorktree {
            repo_root: PathBuf::from("/plain"),
            repo_name: "plain".to_string(),
            path: nested_shadow.clone(),
            branch: Some("shadow-tid-1".to_string()),
            head_short: None,
            is_primary: false,
            is_detached: false,
            is_grein_managed: true,
            dirty_count: 0,
            added_lines: 0,
            deleted_lines: 0,
        },
    ];

    let thread_dir = nested_shadow.join("subdir");
    let idx = EngineRuntime::longest_matching_worktree_index(
        &thread_dir,
        Some(outer.as_path()),
        &discovered,
    );
    assert_eq!(idx, Some(1));
}

#[tokio::test]
async fn remove_worktree_rejects_dirty_shadow_without_killing_session_or_mutating_cwd() {
    use super::super::ports::ThreadUseCasePort;

    let temp = tempfile::tempdir().expect("tempdir");
    let _xdg = crate::test_env::isolate_xdg(temp.path()).await;

    let plain_ws = temp.path().join("plain-ws");
    std::fs::create_dir_all(&plain_ws).expect("mkdir plain_ws");
    std::fs::write(plain_ws.join("notes.txt"), "initial\n").expect("write notes");
    let canon_plain = std::fs::canonicalize(&plain_ws).expect("canon plain");

    let db_path = temp.path().join("dirty_shadow.db");
    let storage = Arc::new(SqliteStorage::open(&db_path).expect("open sqlite"));
    let mut deps = EngineDependencies::for_storage(storage, canon_plain.clone(), None);
    deps.workspace = Arc::new(RoutingWorkspaceIsolator::new());
    let engine = InProcessEngine::with_dependencies(deps).expect("engine");

    let term = engine
        .create_terminal(None, None, Some(canon_plain.to_str().unwrap()), 24, 80)
        .await
        .expect("create terminal");
    let shadow_str = engine
        .ensure_thread_worktree(&term.thread_id)
        .await
        .expect("create shadow");
    let shadow_path = PathBuf::from(&shadow_str);

    let pid_before = engine
        .runtime
        .active_pty_sessions
        .lock()
        .expect("lock pty")
        .get(&term.thread_id)
        .expect("active pty")
        .child_pid();

    std::fs::write(shadow_path.join("notes.txt"), "modified in shadow\n").expect("dirty");

    let err = engine
        .remove_worktree(&shadow_str, false)
        .await
        .expect_err("dirty shadow remove without force must fail");
    assert!(
        matches!(err, EngineError::InvalidParams(ref msg) if msg.contains("uncommitted changes")),
        "expected dirty worktree InvalidParams error, got: {err:?}"
    );
    assert!(shadow_path.is_dir(), "dirty shadow directory must remain");

    let tid = parse_typed_id(&term.thread_id).unwrap();
    let row = engine
        .runtime
        .storage
        .get_thread(&tid)
        .unwrap()
        .expect("thread row");
    assert_eq!(
        row.cwd.as_deref(),
        Some(shadow_str.as_str()),
        "rejected remove_worktree must not mutate attached thread cwd"
    );
    let pid_after = engine
        .runtime
        .active_pty_sessions
        .lock()
        .expect("lock pty")
        .get(&term.thread_id)
        .expect("pty session must remain alive")
        .child_pid();
    assert_eq!(pid_before, pid_after, "PTY session must not be killed");

    engine
        .remove_worktree(&shadow_str, true)
        .await
        .expect("forced remove_worktree succeeds");
    assert!(!shadow_path.exists());
    let row_after = engine.runtime.storage.get_thread(&tid).unwrap().unwrap();
    assert_eq!(
        row_after.cwd.as_deref(),
        Some(canon_plain.to_str().unwrap())
    );
    let _ = engine.list_threads().await;
}

#[tokio::test]
async fn remove_worktree_allows_clean_nested_shadow_inside_dirty_outer_git_repo() {
    use super::super::ports::ThreadUseCasePort;

    let temp = tempfile::tempdir().expect("tempdir");
    let outer_git = init_git_repo(&temp.path().join("outer-git"));
    let nested_xdg = outer_git.join(".nested-xdg");
    std::fs::create_dir_all(&nested_xdg).expect("mkdir nested_xdg");
    let _xdg = crate::test_env::isolate_xdg(&nested_xdg).await;

    let plain_ws = temp.path().join("plain-ws");
    std::fs::create_dir_all(&plain_ws).expect("mkdir plain_ws");
    std::fs::write(plain_ws.join("notes.txt"), "initial\n").expect("write notes");
    let canon_plain = std::fs::canonicalize(&plain_ws).expect("canon plain");

    let db_path = temp.path().join("clean_nested_shadow.db");
    let storage = Arc::new(SqliteStorage::open(&db_path).expect("open sqlite"));
    let mut deps = EngineDependencies::for_storage(storage, canon_plain.clone(), None);
    deps.workspace = Arc::new(RoutingWorkspaceIsolator::new());
    let engine = InProcessEngine::with_dependencies(deps).expect("engine");

    let root_tid = engine
        .focus_or_create_workspace_root(&canon_plain)
        .await
        .expect("root");
    let shadow_str = engine
        .ensure_thread_worktree(&root_tid.0.to_string())
        .await
        .expect("create shadow");
    let shadow_path = PathBuf::from(&shadow_str);
    assert!(shadow_path.starts_with(&outer_git));

    std::fs::write(outer_git.join("README.md"), "dirty outer\n").expect("dirty outer");

    engine
        .remove_worktree(&shadow_str, false)
        .await
        .expect("clean nested shadow must remove without force even if outer git is dirty");
    assert!(!shadow_path.exists());
}
