#![allow(clippy::needless_borrows_for_generic_args)]

use std::fs;
use std::process::Command;
use tempfile::TempDir;

use grein_workspace::allocator::WorkspaceError;
use grein_workspace::allocator::{ThreadId, WorktreeAllocator, WorktreeMode};
use grein_workspace::environment::{EnvironmentDetector, WorkspaceEnvironment};
use grein_workspace::git::{GitRepository, MergeResult};
use grein_workspace::teardown::{TeardownAction, TeardownOutcome};

fn init_test_git_repo() -> TempDir {
    let temp_dir = TempDir::new().expect("failed to create temp dir");
    let root = temp_dir.path();

    let run = |args: &[&str]| {
        let status = Command::new("git")
            .args(args)
            .current_dir(root)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .status()
            .expect("failed to run git command");
        assert!(status.success(), "git command failed: {:?}", args);
    };

    run(&["init"]);
    run(&["config", "user.name", "Grein Test"]);
    run(&["config", "user.email", "test@grein.dev"]);

    let test_file = root.join("main.rs");
    fs::write(&test_file, "fn main() { println!(\"base\"); }\n")
        .expect("failed to write base file");

    run(&["add", "."]);
    run(&["commit", "-m", "Initial commit"]);

    temp_dir
}

fn git_output(dir: &std::path::Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .output()
        .expect("failed to run git command");
    String::from_utf8_lossy(&output.stdout).to_string()
}

#[test]
fn test_nested_subdirectory_detected_as_git_repository() {
    let temp_repo = init_test_git_repo();
    let nested = temp_repo.path().join("a").join("b").join("c");
    fs::create_dir_all(&nested).expect("create nested dirs");

    let status = EnvironmentDetector::new(true).detect(&nested);
    assert_eq!(status.environment, WorkspaceEnvironment::GitRepository);
    assert!(status.git_repo_detected);
}

#[test]
fn test_worktrees_allocated_out_of_tree_without_mutating_exclude() {
    let temp_repo = init_test_git_repo();
    let repo_root = temp_repo.path();
    let wt_base = TempDir::new().expect("failed to create wt base");
    let exclude_path = repo_root.join(".git").join("info").join("exclude");
    let exclude_before = fs::read_to_string(&exclude_path).unwrap_or_default();

    let git_repo = GitRepository::discover(repo_root).expect("should discover git root");
    let allocator = WorktreeAllocator::with_worktrees_base(git_repo, wt_base.path().to_path_buf());
    let mut session = allocator
        .open_session(ThreadId::from("exclude-thread-1"))
        .expect("should open session");
    session
        .transition_to_isolated_worktree()
        .expect("should allocate worktree");

    let worktree_dir = session.working_directory().to_path_buf();
    assert!(
        worktree_dir.starts_with(wt_base.path()),
        "worktree must live under custom base: {}",
        worktree_dir.display()
    );
    fs::write(worktree_dir.join("new_file.rs"), "// new\n").expect("write new file");

    session
        .commit("Add new file")
        .expect("commit should succeed");

    let files = git_output(&worktree_dir, &["show", "--name-only", "--format=", "HEAD"]);
    assert!(files.contains("new_file.rs"), "files: {files}");
    assert!(
        !repo_root.join(".grein").exists(),
        "repo root must not contain .grein"
    );
    assert!(
        !worktree_dir.join(".grein").exists(),
        "worktree must not contain .grein"
    );

    let exclude_after = fs::read_to_string(&exclude_path).unwrap_or_default();
    assert_eq!(exclude_after, exclude_before);
    assert!(
        !exclude_after.contains(".grein"),
        "exclude must not be mutated with .grein/"
    );
}

#[test]
fn test_close_merge_propagates_conflict() {
    let temp_repo = init_test_git_repo();
    let repo_root = temp_repo.path();

    let wt_base = TempDir::new().expect("failed to create wt base");
    let git_repo = GitRepository::discover(repo_root).expect("should discover git root");
    let allocator = WorktreeAllocator::with_worktrees_base(git_repo, wt_base.path().to_path_buf());
    let mut session = allocator
        .open_session(ThreadId::from("merge-conflict-close"))
        .expect("should open session");
    session
        .transition_to_isolated_worktree()
        .expect("should allocate worktree");

    let worktree_dir = session.working_directory().to_path_buf();
    fs::write(
        worktree_dir.join("main.rs"),
        "fn main() { println!(\"from-worktree\"); }\n",
    )
    .expect("write worktree file");
    session
        .commit("Worktree change")
        .expect("commit should succeed");

    fs::write(
        repo_root.join("main.rs"),
        "fn main() { println!(\"from-primary\"); }\n",
    )
    .expect("write primary file");
    for args in [vec!["add", "."], vec!["commit", "-m", "Primary change"]] {
        let status = Command::new("git")
            .args(&args)
            .current_dir(repo_root)
            .status()
            .expect("git failed");
        assert!(status.success());
    }

    match session.close(TeardownAction::Merge) {
        Err(WorkspaceError::MergeConflict(files)) => {
            assert!(files.iter().any(|f| f.ends_with("main.rs")));
        }
        other => panic!("expected MergeConflict error, got: {:?}", other),
    }
}

#[test]
fn test_close_merge_success_cleans_up_worktree() {
    let temp_repo = init_test_git_repo();
    let repo_root = temp_repo.path();

    let wt_base = TempDir::new().expect("failed to create wt base");
    let git_repo = GitRepository::discover(repo_root).expect("should discover git root");
    let allocator = WorktreeAllocator::with_worktrees_base(git_repo, wt_base.path().to_path_buf());
    let mut session = allocator
        .open_session(ThreadId::from("merge-success-close"))
        .expect("should open session");
    session
        .transition_to_isolated_worktree()
        .expect("should allocate worktree");

    let worktree_dir = session.working_directory().to_path_buf();
    fs::write(worktree_dir.join("added.rs"), "// added\n").expect("write worktree file");
    session.commit("Add file").expect("commit should succeed");

    let outcome = session
        .close(TeardownAction::Merge)
        .expect("merge close should succeed");
    assert_eq!(outcome, TeardownOutcome::Merged);
    assert!(!worktree_dir.exists(), "worktree must be removed");
    assert!(
        repo_root.join("added.rs").exists(),
        "merged file in primary"
    );

    let branches = git_output(repo_root, &["branch", "--list"]);
    assert!(
        !branches.contains("merge-success-close"),
        "branch must be removed, got: {branches}"
    );
}

#[test]
fn test_shared_read_transition_to_lazy_allocation() {
    let temp_repo = init_test_git_repo();
    let repo_root = temp_repo.path();

    let wt_base = TempDir::new().expect("failed to create wt base");
    let git_repo = GitRepository::discover(repo_root).expect("should discover git root");
    let allocator = WorktreeAllocator::with_worktrees_base(git_repo, wt_base.path().to_path_buf());

    let thread_id = ThreadId::from("thread-42");
    let mut session = allocator
        .open_session(thread_id.clone())
        .expect("should create initial session");

    assert_eq!(session.mode(), WorktreeMode::SharedRead);
    let worktree_dir = wt_base.path().join("thread-42");
    assert!(
        !worktree_dir.exists(),
        "worktree directory should not exist in shared read mode"
    );

    let canonical_repo_root = fs::canonicalize(repo_root).expect("canonicalize repo_root");
    assert_eq!(session.working_directory(), canonical_repo_root.as_path());

    session
        .transition_to_isolated_worktree()
        .expect("should transition to isolated worktree");

    assert_eq!(session.mode(), WorktreeMode::IsolatedWorktree);
    assert!(
        worktree_dir.exists(),
        "isolated worktree directory should be dynamically created"
    );
    let canonical_wt_dir = fs::canonicalize(&worktree_dir).expect("canonicalize worktree_dir");
    let canonical_session_cwd =
        fs::canonicalize(session.working_directory()).expect("canonicalize session cwd");
    assert_eq!(canonical_session_cwd, canonical_wt_dir);

    let isolated_file = worktree_dir.join("main.rs");
    fs::write(&isolated_file, "fn main() { println!(\"isolated\"); }\n")
        .expect("should write to isolated worktree");

    let base_content =
        fs::read_to_string(repo_root.join("main.rs")).expect("should read base file");
    assert!(base_content.contains("base"));
}

#[test]
fn test_clean_teardown_pruning() {
    let temp_repo = init_test_git_repo();
    let repo_root = temp_repo.path();

    let wt_base = TempDir::new().expect("failed to create wt base");
    let git_repo = GitRepository::discover(repo_root).expect("should discover git root");
    let allocator = WorktreeAllocator::with_worktrees_base(git_repo, wt_base.path().to_path_buf());

    let thread_id = ThreadId::from("clean-thread-101");
    let mut session = allocator
        .open_session(thread_id.clone())
        .expect("should open session");

    session
        .transition_to_isolated_worktree()
        .expect("should allocate worktree");

    let worktree_dir = wt_base.path().join("clean-thread-101");
    assert!(
        worktree_dir.exists(),
        "worktree directory must exist prior to teardown"
    );

    let outcome = session
        .close(TeardownAction::AutoPruneClean)
        .expect("closing clean session should succeed");

    assert_eq!(outcome, TeardownOutcome::Pruned);
    assert!(
        !worktree_dir.exists(),
        "clean worktree directory must be removed after auto-prune"
    );
}

#[test]
fn test_merge_conflict_detection() {
    let temp_repo = init_test_git_repo();
    let repo_root = temp_repo.path();

    let wt_base = TempDir::new().expect("failed to create wt base");
    let git_repo = GitRepository::discover(repo_root).expect("should discover git root");
    let allocator = WorktreeAllocator::with_worktrees_base(git_repo.clone(), wt_base.path().to_path_buf());

    let thread_id = ThreadId::from("conflict-branch-505");
    let mut session = allocator
        .open_session(thread_id.clone())
        .expect("should open session");

    session
        .transition_to_isolated_worktree()
        .expect("should allocate worktree");

    let worktree_dir = wt_base.path().join("conflict-branch-505");

    fs::write(
        worktree_dir.join("main.rs"),
        "fn main() { println!(\"from-worktree\"); }\n",
    )
    .expect("write worktree file");
    session
        .commit("Worktree conflicting commit")
        .expect("commit in worktree should succeed");

    fs::write(
        repo_root.join("main.rs"),
        "fn main() { println!(\"from-base-workspace\"); }\n",
    )
    .expect("write primary file");

    let status = Command::new("git")
        .args(["add", "."])
        .current_dir(repo_root)
        .status()
        .expect("git add failed");
    assert!(status.success());

    let status = Command::new("git")
        .args(["commit", "-m", "Conflicting base commit"])
        .current_dir(repo_root)
        .status()
        .expect("git commit failed");
    assert!(status.success());

    let merge_result = session.merge_to_primary();
    match merge_result {
        Ok(MergeResult::Conflict { conflicting_files }) => {
            assert!(conflicting_files.iter().any(|f| f.ends_with("main.rs")));
        }
        other => panic!("expected conflict merge result, got: {:?}", other),
    }
}

#[test]
fn test_transition_uses_dash_b_with_collision_retry_without_overwriting_existing_branch() {
    let temp_repo = init_test_git_repo();
    let repo_root = temp_repo.path();
    let wt_base = TempDir::new().expect("wt base");

    // Pre-create worktree-collide-1 with a distinct commit that must NOT be overwritten.
    let status = Command::new("git")
        .args(["checkout", "-b", "worktree-collide-1"])
        .current_dir(repo_root)
        .status()
        .expect("git checkout -b");
    assert!(status.success());
    fs::write(repo_root.join("precious.txt"), "do not lose\n").expect("write precious");
    let status = Command::new("git")
        .args(["add", "."])
        .current_dir(repo_root)
        .status()
        .expect("git add");
    assert!(status.success());
    let status = Command::new("git")
        .args(["commit", "-m", "Precious commit"])
        .current_dir(repo_root)
        .status()
        .expect("git commit");
    assert!(status.success());
    let precious_sha = git_output(repo_root, &["rev-parse", "worktree-collide-1"])
        .trim()
        .to_string();

    let status = Command::new("git")
        .args(["checkout", "-"])
        .current_dir(repo_root)
        .status()
        .expect("git checkout -");
    assert!(status.success());

    let allocator = WorktreeAllocator::with_worktrees_base(
        GitRepository::discover(repo_root).expect("discover"),
        wt_base.path().to_path_buf(),
    );
    let mut session = allocator
        .open_session(ThreadId::from("collide-1"))
        .expect("open session");
    session
        .transition_to_isolated_worktree()
        .expect("transition must retry past existing branch without overwriting");

    assert_eq!(
        git_output(repo_root, &["rev-parse", "worktree-collide-1"]).trim(),
        precious_sha,
        "existing branch commit must NOT be clobbered by -B"
    );
    assert_eq!(session.branch_name(), "worktree-collide-1-2");
    assert_eq!(
        session.worktree_dir(),
        wt_base.path().join("collide-1-2").as_path()
    );
    assert!(session.working_directory().is_dir());
}

#[test]
fn test_merge_to_primary_returns_git_error_on_non_conflict_failures() {
    let temp_repo = init_test_git_repo();
    let repo_root = temp_repo.path();
    let wt_base = TempDir::new().expect("wt base");

    let allocator = WorktreeAllocator::with_worktrees_base(
        GitRepository::discover(repo_root).expect("discover"),
        wt_base.path().to_path_buf(),
    );

    // 1. Missing branch must return GitError, NOT MergeResult::Conflict.
    let missing_session = allocator
        .open_session(ThreadId::from("never-created"))
        .expect("open session");
    let missing_err = missing_session
        .merge_to_primary()
        .expect_err("merging nonexistent branch must return GitError");
    assert!(matches!(missing_err, WorkspaceError::GitError(_)));

    // 2. Dirty primary worktree blocking merge must return GitError, NOT MergeResult::Conflict.
    let mut session = allocator
        .open_session(ThreadId::from("dirty-primary-block"))
        .expect("open session");
    session
        .transition_to_isolated_worktree()
        .expect("isolate");
    fs::write(
        session.working_directory().join("main.rs"),
        "fn main() { println!(\"from-wt\"); }\n",
    )
    .expect("write wt");
    session.commit("WT change").expect("commit wt");

    fs::write(
        repo_root.join("main.rs"),
        "fn main() { println!(\"dirty-uncommitted\"); }\n",
    )
    .expect("dirty primary");
    let dirty_err = session
        .merge_to_primary()
        .expect_err("dirty primary blocking merge must return GitError");
    assert!(matches!(dirty_err, WorkspaceError::GitError(_)));
    assert!(
        fs::read_to_string(repo_root.join("main.rs"))
            .expect("read primary")
            .contains("dirty-uncommitted"),
        "dirty primary change must not be clobbered"
    );
}

#[test]
fn test_autoprune_clean_keeps_worktree_with_unmerged_commits() {
    let temp_repo = init_test_git_repo();
    let repo_root = temp_repo.path();
    let wt_base = TempDir::new().expect("wt base");

    let allocator = WorktreeAllocator::with_worktrees_base(
        GitRepository::discover(repo_root).expect("discover"),
        wt_base.path().to_path_buf(),
    );
    let mut session = allocator
        .open_session(ThreadId::from("unmerged-commit-keep"))
        .expect("open session");
    session
        .transition_to_isolated_worktree()
        .expect("isolate");

    let wt_dir = session.working_directory().to_path_buf();
    fs::write(wt_dir.join("feature.rs"), "pub fn feat() {}\n").expect("write feature");
    session.commit("Unmerged feature commit").expect("commit");

    let outcome = session
        .close(TeardownAction::AutoPruneClean)
        .expect("AutoPruneClean must succeed by keeping unmerged worktree");
    assert_eq!(outcome, TeardownOutcome::Kept);
    assert!(
        wt_dir.is_dir(),
        "worktree with unmerged commits must NOT be pruned"
    );
    let branches = git_output(repo_root, &["branch", "--list", "worktree-unmerged-commit-keep"]);
    assert!(
        branches.contains("worktree-unmerged-commit-keep"),
        "branch with unmerged commits must NOT be deleted: {branches}"
    );
}

#[test]
fn test_discard_propagates_cleanup_errors_instead_of_swallowing() {
    let temp_repo = init_test_git_repo();
    let repo_root = temp_repo.path();
    let wt_base = TempDir::new().expect("wt base");

    let allocator = WorktreeAllocator::with_worktrees_base(
        GitRepository::discover(repo_root).expect("discover"),
        wt_base.path().to_path_buf(),
    );
    let mut session = allocator
        .open_session(ThreadId::from("locked-wt-discard"))
        .expect("open session");
    session
        .transition_to_isolated_worktree()
        .expect("isolate");

    let wt_dir = session.working_directory().to_path_buf();
    let lock_status = Command::new("git")
        .args(["worktree", "lock", wt_dir.to_str().expect("utf8")])
        .current_dir(repo_root)
        .status()
        .expect("git worktree lock");
    assert!(lock_status.success());

    let err = session
        .close(TeardownAction::Discard)
        .expect_err("locked worktree removal failure must propagate as error");
    assert!(matches!(err, WorkspaceError::GitError(_)));
    assert_eq!(session.mode(), WorktreeMode::IsolatedWorktree);
}
