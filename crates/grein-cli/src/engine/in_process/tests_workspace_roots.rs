use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use grein_core::model::ThreadId;
use grein_core::storage::sqlite::SqliteStorage;
use grein_workspace::RoutingWorkspaceIsolator;

use super::super::ports::{
    AutocompleteContextPort, ServerInfoPort, TerminalPtyUseCasePort, ThreadUseCasePort,
    WorktreeUseCasePort,
};
use super::super::types::parse_typed_id;
use super::{EngineDependencies, InProcessEngine};

fn init_git_repo(dir: &Path) -> PathBuf {
    std::fs::create_dir_all(dir).expect("mkdir repo");
    let run = |args: &[&str]| {
        let status = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .status()
            .expect("run git");
        assert!(status.success(), "git {args:?} failed");
    };
    run(&["init"]);
    run(&["config", "user.name", "Grein Test"]);
    run(&["config", "user.email", "test@grein.dev"]);
    std::fs::write(dir.join("README.md"), "# Repo\n").expect("write README");
    run(&["add", "."]);
    run(&["commit", "-m", "initial"]);
    std::fs::canonicalize(dir).expect("canon repo")
}

fn hybrid_engine(db_path: &Path, launch_cwd: PathBuf) -> InProcessEngine {
    let storage = Arc::new(SqliteStorage::open(db_path).expect("open sqlite"));
    let mut deps = EngineDependencies::for_storage(storage, launch_cwd, None);
    deps.workspace = Arc::new(RoutingWorkspaceIsolator::new());
    InProcessEngine::with_dependencies(deps).expect("with_dependencies")
}

#[tokio::test]
async fn multi_repo_ensure_thread_worktree_and_prune_worktrees_use_thread_roots() {
    let temp = tempfile::tempdir().expect("tempdir");
    let _xdg = crate::test_env::isolate_xdg(temp.path()).await;

    let repo_a = init_git_repo(&temp.path().join("repo-a"));
    let repo_b = init_git_repo(&temp.path().join("repo-b"));
    let plain_launch = temp.path().join("plain-launch");
    std::fs::create_dir_all(&plain_launch).expect("mkdir plain_launch");
    let db_path = temp.path().join("global.db");

    let engine = hybrid_engine(&db_path, plain_launch.clone());
    let root_a_tid = engine
        .focus_or_create_workspace_root(&repo_a)
        .await
        .expect("root a");
    let root_b_tid = engine
        .focus_or_create_workspace_root(&repo_b)
        .await
        .expect("root b");
    let branch_a = engine
        .fork_thread_with_title(Some(&root_a_tid.0.to_string()), Some("Branch A"))
        .await
        .expect("fork a");
    let branch_b = engine
        .fork_thread_with_title(Some(&root_b_tid.0.to_string()), Some("Branch B"))
        .await
        .expect("fork b");

    let wt_a = engine
        .ensure_thread_worktree(&branch_a.thread_id)
        .await
        .expect("wt a");
    let wt_b = engine
        .ensure_thread_worktree(&branch_b.thread_id)
        .await
        .expect("wt b");

    let wt_base_a = std::fs::canonicalize(grein_core::paths::worktrees_dir_for_repo(&repo_a))
        .unwrap_or_else(|_| grein_core::paths::worktrees_dir_for_repo(&repo_a));
    let wt_base_b = std::fs::canonicalize(grein_core::paths::worktrees_dir_for_repo(&repo_b))
        .unwrap_or_else(|_| grein_core::paths::worktrees_dir_for_repo(&repo_b));
    assert!(
        Path::new(&wt_a).starts_with(&wt_base_a),
        "wt_a {wt_a} must be under repo A worktrees {}",
        wt_base_a.display()
    );
    assert!(
        Path::new(&wt_b).starts_with(&wt_base_b),
        "wt_b {wt_b} must be under repo B worktrees {}",
        wt_base_b.display()
    );

    let stale_a = temp.path().join("stale-a");
    let stale_b = temp.path().join("stale-b");
    for (repo, stale, branch) in [
        (&repo_a, &stale_a, "stale-br-a"),
        (&repo_b, &stale_b, "stale-br-b"),
    ] {
        assert!(Command::new("git")
            .args(["worktree", "add", "-b", branch])
            .arg(stale)
            .current_dir(repo)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .status()
            .expect("git worktree add")
            .success());
        std::fs::remove_dir_all(stale).expect("delete stale wt");
    }

    let prune_summary = engine.prune_worktrees().await.expect("prune multi-repo");
    assert!(
        prune_summary.contains("stale-a") && prune_summary.contains("stale-b"),
        "prune summary must include both repos: {prune_summary}"
    );
}

#[tokio::test]
async fn focus_or_create_workspace_root_matches_worktree_subdir_and_preserves_roots_across_launches(
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let _xdg = crate::test_env::isolate_xdg(temp.path()).await;

    let repo_a = init_git_repo(&temp.path().join("alpha-repo"));
    let repo_a_sub = repo_a.join("crates/sub");
    std::fs::create_dir_all(&repo_a_sub).expect("mkdir sub");
    let repo_b = init_git_repo(&temp.path().join("beta-repo"));
    let plain_c = temp.path().join("plain-gamma");
    std::fs::create_dir_all(&plain_c).expect("mkdir plain_c");
    let canon_plain_c = std::fs::canonicalize(&plain_c).expect("canon plain_c");
    let db_path = temp.path().join("global_focus.db");

    let engine1 = hybrid_engine(&db_path, repo_a.clone());
    let main = engine1.ensure_main_thread().await.expect("ensure main");
    let main_tid: ThreadId = parse_typed_id(&main.thread_id).unwrap();

    let info = engine1
        .server_info()
        .await
        .expect("server_info")
        .expect("Some(ServerInfo)");
    assert_eq!(info.protocol_version, 1);
    assert_eq!(info.pid, std::process::id());
    assert!(!info.started_at.is_empty());

    let branch_a = engine1
        .fork_thread_with_title(Some(&main.thread_id), Some("feat"))
        .await
        .expect("fork");
    let wt_a = PathBuf::from(
        engine1
            .ensure_thread_worktree(&branch_a.thread_id)
            .await
            .expect("wt_a"),
    );

    assert_eq!(
        engine1
            .focus_or_create_workspace_root(&repo_a)
            .await
            .unwrap(),
        main_tid
    );
    assert_eq!(
        engine1
            .focus_or_create_workspace_root(&repo_a_sub)
            .await
            .unwrap(),
        main_tid
    );
    assert_eq!(
        engine1.focus_or_create_workspace_root(&wt_a).await.unwrap(),
        main_tid
    );

    let root_b_tid = engine1
        .focus_or_create_workspace_root(&repo_b)
        .await
        .expect("create root b");
    assert_ne!(root_b_tid, main_tid);
    let root_b_row = engine1
        .runtime
        .storage
        .get_thread(&root_b_tid)
        .unwrap()
        .unwrap();
    assert_eq!(root_b_row.title, "beta-repo");
    assert_eq!(root_b_row.cwd.as_deref(), Some(repo_b.to_str().unwrap()));
    assert_eq!(
        root_b_row.workspace_root.as_deref(),
        Some(repo_b.to_str().unwrap())
    );

    let repo_b_sub = repo_b.join("nested");
    std::fs::create_dir_all(&repo_b_sub).expect("mkdir repo_b_sub");
    engine1
        .set_thread_cwd(&root_b_tid.0.to_string(), repo_b_sub.to_str().unwrap())
        .await
        .expect("set_thread_cwd");
    let after_cwd = engine1
        .runtime
        .storage
        .get_thread(&root_b_tid)
        .unwrap()
        .unwrap();
    assert_eq!(
        after_cwd.cwd.as_deref(),
        Some(
            std::fs::canonicalize(&repo_b_sub)
                .unwrap()
                .to_str()
                .unwrap()
        )
    );
    assert_eq!(
        after_cwd.workspace_root.as_deref(),
        Some(repo_b.to_str().unwrap())
    );

    let meta = engine1.thread_metadata().await.expect("meta");
    let meta_main = meta
        .iter()
        .find(|m| m.thread_id == main.thread_id)
        .expect("meta main");
    assert_eq!(
        meta_main.workspace_root.as_deref(),
        Some(repo_a.to_str().unwrap())
    );
    let meta_b = meta
        .iter()
        .find(|m| m.thread_id == root_b_tid.0.to_string())
        .expect("meta b");
    assert_eq!(
        meta_b.workspace_root.as_deref(),
        Some(repo_b.to_str().unwrap())
    );

    drop(engine1);

    let engine2 = hybrid_engine(&db_path, canon_plain_c.clone());
    assert_eq!(
        engine2
            .focus_or_create_workspace_root(&repo_a)
            .await
            .unwrap(),
        main_tid
    );
    assert_eq!(
        engine2
            .focus_or_create_workspace_root(&repo_b)
            .await
            .unwrap(),
        root_b_tid
    );

    let root_c_tid = engine2
        .focus_or_create_workspace_root(&canon_plain_c)
        .await
        .expect("create plain_c root");
    assert_ne!(root_c_tid, main_tid);
    assert_ne!(root_c_tid, root_b_tid);

    let wt_main = engine2
        .ensure_thread_worktree(&main.thread_id)
        .await
        .expect("main worktree in repo_a");
    assert!(Path::new(&wt_main).join(".git").exists());

    let shadow_c = engine2
        .ensure_thread_worktree(&root_c_tid.0.to_string())
        .await
        .expect("shadow copy in plain_c");
    assert!(Path::new(&shadow_c).is_dir());
    assert!(!Path::new(&shadow_c).join(".git").exists());

    struct MinimalDefaultServerInfo;
    impl ServerInfoPort for MinimalDefaultServerInfo {}
    assert_eq!(MinimalDefaultServerInfo.server_info().await.unwrap(), None);
}

#[tokio::test]
async fn nested_shadow_copy_inside_outer_git_repo_resolves_to_shadow_primary_root() {
    let temp = tempfile::tempdir().expect("tempdir");
    let outer_git = init_git_repo(&temp.path().join("outer-git"));
    let nested_xdg = outer_git.join(".nested-xdg");
    std::fs::create_dir_all(&nested_xdg).expect("mkdir nested_xdg");
    let _xdg = crate::test_env::isolate_xdg(&nested_xdg).await;

    let plain_ws = temp.path().join("plain-ws");
    std::fs::create_dir_all(&plain_ws).expect("mkdir plain_ws");
    std::fs::write(plain_ws.join("notes.txt"), "hello\n").expect("write notes");
    let canon_plain = std::fs::canonicalize(&plain_ws).expect("canon plain");

    let db_path = temp.path().join("nested_shadow.db");
    let engine = hybrid_engine(&db_path, canon_plain.clone());
    let root_tid = engine
        .focus_or_create_workspace_root(&canon_plain)
        .await
        .expect("create plain root");
    let shadow_path_str = engine
        .ensure_thread_worktree(&root_tid.0.to_string())
        .await
        .expect("create nested shadow");
    let shadow_path = PathBuf::from(&shadow_path_str);
    assert!(
        shadow_path.starts_with(&outer_git),
        "test setup requires shadow {shadow_path_str} inside outer git {}",
        outer_git.display()
    );
    let shadow_sub = shadow_path.join("nested-sub");
    std::fs::create_dir_all(&shadow_sub).expect("mkdir shadow_sub");

    assert_eq!(
        engine
            .runtime
            .resolve_canonical_workspace_root(&shadow_path),
        canon_plain
    );
    assert_eq!(
        engine.runtime.resolve_canonical_workspace_root(&shadow_sub),
        canon_plain
    );
    assert_eq!(
        engine
            .focus_or_create_workspace_root(&shadow_path)
            .await
            .expect("focus nested shadow"),
        root_tid
    );
}

#[tokio::test]
async fn focus_or_create_workspace_root_preserves_existing_terminal_root() {
    let temp = tempfile::tempdir().expect("tempdir");
    let _xdg = crate::test_env::isolate_xdg(temp.path()).await;

    let plain_a = temp.path().join("plain-a");
    std::fs::create_dir_all(&plain_a).expect("mkdir plain_a");
    let canon_a = std::fs::canonicalize(&plain_a).expect("canon_a");
    let db_path = temp.path().join("term_preserve.db");

    let engine = hybrid_engine(&db_path, canon_a.clone());
    let term = engine
        .create_terminal(None, None, Some(canon_a.to_str().unwrap()), 24, 80)
        .await
        .expect("create terminal");
    let term_tid: ThreadId = parse_typed_id(&term.thread_id).unwrap();

    let focused = engine
        .focus_or_create_workspace_root(&canon_a)
        .await
        .expect("focus existing terminal root");
    assert_eq!(focused, term_tid);
    let all_after_focus = engine.list_threads().await.expect("list_threads");
    assert_eq!(
        all_after_focus.len(),
        2,
        "focusing a terminal-only workspace must keep ProfileRoot + Terminal without injecting an unwanted Agent root"
    );

    let plain_b = temp.path().join("plain-b");
    std::fs::create_dir_all(&plain_b).expect("mkdir plain_b");
    let canon_b = std::fs::canonicalize(&plain_b).expect("canon_b");

    assert_eq!(
        engine
            .focus_or_create_workspace_for_mode(&canon_a, grein_core::model::ThreadKind::Terminal)
            .await
            .expect("focus terminal mode on existing"),
        term_tid
    );

    let term_b_tid = engine
        .focus_or_create_workspace_for_mode(&canon_b, grein_core::model::ThreadKind::Terminal)
        .await
        .expect("create terminal root in plain_b");
    assert_ne!(term_b_tid, term_tid);
    let term_b_row = engine
        .runtime
        .storage
        .get_thread(&term_b_tid)
        .unwrap()
        .unwrap();
    assert_eq!(term_b_row.kind, grein_core::model::ThreadKind::Terminal);
    assert_eq!(term_b_row.cwd.as_deref(), canon_b.to_str());

    let agent_a_tid = engine
        .focus_or_create_workspace_for_mode(&canon_a, grein_core::model::ThreadKind::Agent)
        .await
        .expect("explicit agent mode creates agent root");
    assert_ne!(agent_a_tid, term_tid);
    let agent_a_row = engine
        .runtime
        .storage
        .get_thread(&agent_a_tid)
        .unwrap()
        .unwrap();
    assert_eq!(agent_a_row.kind, grein_core::model::ThreadKind::Agent);

    assert!(engine
        .focus_or_create_workspace_for_mode(&canon_a, grein_core::model::ThreadKind::Group)
        .await
        .is_err());
}

#[tokio::test]
async fn list_workspace_files_discovers_agent_repo_or_worktree_root_never_launch_cwd() {
    let temp = tempfile::tempdir().expect("tempdir");
    let _xdg = crate::test_env::isolate_xdg(temp.path()).await;

    let launch_repo = init_git_repo(&temp.path().join("launch-repo"));
    std::fs::write(launch_repo.join("launch_only.rs"), "pub fn launch() {}\n").unwrap();

    let agent_repo = init_git_repo(&temp.path().join("agent-repo"));
    std::fs::create_dir_all(agent_repo.join("src")).unwrap();
    std::fs::write(agent_repo.join("src/server.rs"), "pub fn serve() {}\n").unwrap();
    std::fs::write(
        agent_repo.join("Cargo.toml"),
        "[package]\nname = \"agent\"\n",
    )
    .unwrap();

    let wt_dir = temp.path().join("agent-wt");
    assert!(Command::new("git")
        .args(["worktree", "add", "-b", "wt-files-branch"])
        .arg(&wt_dir)
        .current_dir(&agent_repo)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .status()
        .expect("git worktree add")
        .success());
    let wt_canon = std::fs::canonicalize(&wt_dir).expect("canon wt");
    std::fs::create_dir_all(wt_canon.join("nested")).unwrap();
    std::fs::write(wt_canon.join("wt_only.rs"), "pub fn wt() {}\n").unwrap();

    let db_path = temp.path().join("ws_files.db");
    let engine = hybrid_engine(&db_path, launch_repo.clone());

    let sub_files = engine
        .list_workspace_files(Some(agent_repo.join("src").to_str().unwrap()))
        .await
        .expect("list agent repo files from subdir");
    assert!(
        sub_files.contains(&"src/server.rs".to_string()),
        "must discover repo root and return repo-relative path: {sub_files:?}"
    );
    assert!(
        sub_files.contains(&"Cargo.toml".to_string()),
        "must include repo root Cargo.toml when cwd is subdir: {sub_files:?}"
    );
    assert!(
        !sub_files.contains(&"launch_only.rs".to_string()),
        "must never fall back to launch_repo files: {sub_files:?}"
    );

    let wt_files = engine
        .list_workspace_files(Some(wt_canon.join("nested").to_str().unwrap()))
        .await
        .expect("list linked worktree files from subdir");
    assert!(
        wt_files.contains(&"wt_only.rs".to_string()),
        "must discover linked worktree root from nested subdir: {wt_files:?}"
    );
    assert!(
        !wt_files.contains(&"launch_only.rs".to_string()),
        "worktree listing must not leak launch_repo files: {wt_files:?}"
    );

    let fallback_files = engine
        .list_workspace_files(Some("/nonexistent/grein/missing_dir_xyz"))
        .await
        .expect("fallback list");
    assert!(
        fallback_files.contains(&"launch_only.rs".to_string()),
        "nonexistent explicit root falls back to engine launch cwd: {fallback_files:?}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn list_workspace_files_discovers_repo_through_symlinked_subdir() {
    let temp = tempfile::tempdir().expect("tempdir");
    let _xdg = crate::test_env::isolate_xdg(temp.path()).await;

    let launch_repo = init_git_repo(&temp.path().join("launch-repo"));
    std::fs::write(launch_repo.join("launch_only.rs"), "pub fn launch() {}\n").unwrap();

    let agent_repo = init_git_repo(&temp.path().join("agent-repo"));
    std::fs::create_dir_all(agent_repo.join("src")).unwrap();
    std::fs::write(agent_repo.join("src/server.rs"), "pub fn serve() {}\n").unwrap();
    std::fs::write(
        agent_repo.join("Cargo.toml"),
        "[package]\nname = \"agent\"\n",
    )
    .unwrap();

    let linked_sub = temp.path().join("linked-agent-src");
    std::os::unix::fs::symlink(agent_repo.join("src"), &linked_sub).expect("create symlink");

    let db_path = temp.path().join("ws_symlink.db");
    let engine = hybrid_engine(&db_path, launch_repo);

    let files = engine
        .list_workspace_files(Some(linked_sub.to_str().unwrap()))
        .await
        .expect("list files through symlinked subdir");
    assert!(
        files.contains(&"src/server.rs".to_string()),
        "must discover real repo root through symlinked subdir: {files:?}"
    );
    assert!(
        files.contains(&"Cargo.toml".to_string()),
        "must include repo root Cargo.toml through symlinked subdir: {files:?}"
    );
    assert!(
        !files.contains(&"launch_only.rs".to_string()),
        "must not leak launch_repo files: {files:?}"
    );
}
