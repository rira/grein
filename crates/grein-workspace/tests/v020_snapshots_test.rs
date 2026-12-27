mod common;

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use common::{init_repo_with_user_config, init_repo_without_user_config, run_git_env, run_git_ok};
use grein_workspace::{GitWorktreeDriver, SnapshotHandle, WorkspaceSnapshotPort};
use tempfile::TempDir;

#[tokio::test]
async fn capture_snapshot_without_git_user_config_leaves_index_and_head_untouched() {
    let temp = TempDir::new().expect("tempdir");
    let repo = init_repo_without_user_config(temp.path(), "no-user-repo");
    let head_before = run_git_ok(&repo, &["rev-parse", "HEAD"]).trim().to_string();

    fs::write(repo.join("staged.txt"), "staged content\n").expect("write staged");
    run_git_ok(&repo, &["add", "staged.txt"]);
    fs::write(repo.join("tracked.txt"), "modified unstaged\n").expect("modify tracked");
    fs::write(repo.join("untracked.txt"), "new untracked\n").expect("write untracked");

    let driver = GitWorktreeDriver::with_worktrees_base(temp.path().join("worktrees"));
    let captured = driver
        .capture_snapshot(&repo, "snap-no-user_1")
        .await
        .expect("capture snapshot without user.name/email");

    assert!(captured.handle.backend_is_git);
    assert_eq!(
        captured.handle.git_ref.as_deref(),
        Some("refs/grein/snapshots/snap-no-user_1")
    );
    assert_eq!(
        captured.base_head_oid.as_deref(),
        Some(head_before.as_str())
    );
    assert_eq!(captured.files_changed, 3);

    let head_after = run_git_ok(&repo, &["rev-parse", "HEAD"]).trim().to_string();
    assert_eq!(head_after, head_before, "HEAD must not move");

    let cached_only = run_git_ok(&repo, &["diff", "--cached", "--name-only"]);
    assert_eq!(
        cached_only.trim(),
        "staged.txt",
        "real git index must remain untouched"
    );

    let porcelain = run_git_ok(&repo, &["status", "--porcelain"]);
    assert!(porcelain.contains("?? untracked.txt"));

    let commit_oid = captured.handle.commit_oid.as_deref().expect("commit oid");
    let ref_oid = run_git_ok(
        &repo,
        &[
            "rev-parse",
            "--verify",
            "refs/grein/snapshots/snap-no-user_1",
        ],
    );
    assert_eq!(ref_oid.trim(), commit_oid);

    let ident = run_git_ok(
        &repo,
        &["show", "-s", "--format=%an <%ae> | %cn <%ce>", commit_oid],
    );
    assert_eq!(ident.trim(), "grein <grein@local> | grein <grein@local>");
}

#[tokio::test]
async fn unborn_head_capture_and_restore_works_cleanly() {
    let temp = TempDir::new().expect("tempdir");
    let repo = temp.path().join("unborn-repo");
    fs::create_dir_all(&repo).expect("mkdir");
    run_git_ok(&repo, &["init"]);

    fs::write(repo.join("alpha.txt"), "one\ntwo\n").expect("write alpha");
    fs::create_dir_all(repo.join("nested")).expect("mkdir nested");
    fs::write(repo.join("nested/beta.txt"), "three\n").expect("write beta");

    let driver = GitWorktreeDriver::with_worktrees_base(temp.path().join("worktrees"));
    let captured = driver
        .capture_snapshot(&repo, "snap-unborn")
        .await
        .expect("capture unborn snapshot");

    assert!(captured.base_head_oid.is_none());
    assert_eq!(captured.files_changed, 2);
    assert_eq!(captured.insertions, 3);
    assert_eq!(captured.deletions, 0);

    fs::write(repo.join("alpha.txt"), "changed\n").expect("modify alpha");
    fs::remove_file(repo.join("nested/beta.txt")).expect("remove beta");
    fs::create_dir_all(repo.join("extra")).expect("mkdir extra");
    fs::write(repo.join("extra/noise.txt"), "noise\n").expect("write noise");

    let stats = driver
        .restore_snapshot_in_place(&repo, &captured.handle)
        .await
        .expect("restore unborn snapshot");
    assert!(!stats.was_noop);
    assert_eq!(stats.files_restored, 2);
    assert_eq!(stats.files_removed, 1);

    assert_eq!(
        fs::read_to_string(repo.join("alpha.txt")).expect("read alpha"),
        "one\ntwo\n"
    );
    assert_eq!(
        fs::read_to_string(repo.join("nested/beta.txt")).expect("read beta"),
        "three\n"
    );
    assert!(!repo.join("extra/noise.txt").exists());
    assert!(!repo.join("extra").exists());

    let head_check = run_git_env(&repo, &["rev-parse", "--verify", "HEAD"], &[]);
    assert!(!head_check.status.success(), "HEAD must remain unborn");
    let cached = run_git_ok(&repo, &["diff", "--cached", "--name-only"]);
    assert!(cached.trim().is_empty(), "real index must stay empty");
}

#[tokio::test]
async fn rewind_and_fork_creates_worktree_at_snapshot_state_after_repo_moves_on() {
    let temp = TempDir::new().expect("tempdir");
    let repo = init_repo_with_user_config(temp.path(), "fork-repo");
    fs::write(repo.join("app.txt"), "v1\n").expect("write v1");
    run_git_ok(&repo, &["add", "app.txt"]);
    run_git_ok(&repo, &["commit", "-m", "v1"]);

    fs::write(repo.join("app.txt"), "v2-wip\n").expect("write v2 wip");
    fs::write(repo.join("wip.txt"), "wip-only\n").expect("write wip");

    let worktrees_base = temp.path().join("worktrees");
    let driver = GitWorktreeDriver::with_worktrees_base(&worktrees_base);
    let snap = driver
        .capture_snapshot(&repo, "snap-fork-point")
        .await
        .expect("capture fork point");

    fs::write(repo.join("app.txt"), "v3-main\n").expect("write v3");
    fs::remove_file(repo.join("wip.txt")).expect("remove wip");
    fs::write(repo.join("later.txt"), "later commit\n").expect("write later");
    run_git_ok(&repo, &["add", "-A"]);
    run_git_ok(&repo, &["commit", "-m", "v3"]);

    let forked = driver
        .fork_worktree_from_snapshot(&repo, &snap.handle, "forked-wt", "branch-snap-fork")
        .await
        .expect("fork worktree from snapshot");

    assert_eq!(forked.branch.as_deref(), Some("branch-snap-fork"));
    assert!(forked
        .path
        .starts_with(fs::canonicalize(&worktrees_base).unwrap_or(worktrees_base)));
    assert_eq!(
        fs::read_to_string(forked.path.join("app.txt")).expect("read forked app"),
        "v2-wip\n"
    );
    assert_eq!(
        fs::read_to_string(forked.path.join("wip.txt")).expect("read forked wip"),
        "wip-only\n"
    );
    assert!(!forked.path.join("later.txt").exists());

    let empty_handle = SnapshotHandle {
        snapshot_id: "missing-ref".to_string(),
        backend_is_git: true,
        git_ref: None,
        commit_oid: None,
        tree_oid: snap.handle.tree_oid.clone(),
        shadow_path: None,
    };
    assert!(
        driver
            .fork_worktree_from_snapshot(&repo, &empty_handle, "bad-fork", "bad-branch")
            .await
            .is_err(),
        "must refuse to fork HEAD when snapshot commit/ref is missing"
    );
}

#[tokio::test]
async fn safe_in_place_restore_preserves_gitignored_and_handles_non_ascii_and_noop() {
    let temp = TempDir::new().expect("tempdir");
    let repo = init_repo_with_user_config(temp.path(), "safe-restore-repo");

    fs::write(repo.join(".gitignore"), "target/\nnode_modules/\n").expect("write gitignore");
    fs::create_dir_all(repo.join("src")).expect("mkdir src");
    fs::write(repo.join("src/lib.rs"), "pub fn v1() {}\n").expect("write lib.rs");
    let non_ascii_rel = "café/naïve-日本語.txt";
    fs::create_dir_all(repo.join("café")).expect("mkdir non-ascii");
    fs::write(repo.join(non_ascii_rel), "original utf8 content\n").expect("write non-ascii");
    run_git_ok(&repo, &["add", "-A"]);
    run_git_ok(&repo, &["commit", "-m", "add initial tree"]);

    fs::create_dir_all(repo.join("target")).expect("mkdir target");
    fs::write(repo.join("target/artifact.bin"), b"\x00\x01\x02artifact").expect("write artifact");
    fs::create_dir_all(repo.join("node_modules")).expect("mkdir node_modules");
    fs::write(repo.join("node_modules/pkg.js"), "module.exports = 42;\n").expect("write pkg");

    let driver = GitWorktreeDriver::with_worktrees_base(temp.path().join("worktrees"));
    let snap = driver
        .capture_snapshot(&repo, "snap-safe")
        .await
        .expect("capture safe snapshot");

    fs::write(repo.join("src/lib.rs"), "pub fn v2() {}\n").expect("edit lib.rs");
    fs::remove_file(repo.join("README.md")).expect("delete README");
    fs::write(repo.join(non_ascii_rel), "mutated utf8\n").expect("edit non-ascii");
    fs::create_dir_all(repo.join("temp_dir/sub")).expect("mkdir temp_dir");
    fs::write(repo.join("temp_dir/sub/extra.txt"), "extra\n").expect("write extra");
    fs::write(repo.join("stray_root.txt"), "stray\n").expect("write stray");

    let stats = driver
        .restore_snapshot_in_place(&repo, &snap.handle)
        .await
        .expect("restore snapshot");
    assert!(!stats.was_noop);
    assert_eq!(stats.files_restored, 3);
    assert_eq!(stats.files_removed, 2);

    assert_eq!(
        fs::read_to_string(repo.join("src/lib.rs")).expect("read lib"),
        "pub fn v1() {}\n"
    );
    assert_eq!(
        fs::read_to_string(repo.join("README.md")).expect("read readme"),
        "initial\n"
    );
    assert_eq!(
        fs::read_to_string(repo.join(non_ascii_rel)).expect("read non-ascii"),
        "original utf8 content\n"
    );
    assert!(!repo.join("stray_root.txt").exists());
    assert!(!repo.join("temp_dir").exists());

    assert_eq!(
        fs::read(repo.join("target/artifact.bin")).expect("read target artifact"),
        b"\x00\x01\x02artifact"
    );
    assert_eq!(
        fs::read_to_string(repo.join("node_modules/pkg.js")).expect("read node_modules"),
        "module.exports = 42;\n"
    );
    assert!(repo.join(".git").is_dir());

    let noop_stats = driver
        .restore_snapshot_in_place(&repo, &snap.handle)
        .await
        .expect("second restore should be noop");
    assert!(noop_stats.was_noop);
    assert_eq!(noop_stats.files_restored, 0);
    assert_eq!(noop_stats.files_removed, 0);
}

#[tokio::test]
async fn diff_between_two_snapshots_and_live_working_tree_with_truncation() {
    let temp = TempDir::new().expect("tempdir");
    let repo = init_repo_with_user_config(temp.path(), "diff-repo");
    let driver = GitWorktreeDriver::with_worktrees_base(temp.path().join("worktrees"));

    let snap_a = driver
        .capture_snapshot(&repo, "snap-a")
        .await
        .expect("capture snap-a");

    fs::write(repo.join("README.md"), "updated line 1\nupdated line 2\n").expect("edit readme");
    fs::write(repo.join("added.txt"), "added 1\nadded 2\n").expect("write added");

    let snap_b = driver
        .capture_snapshot(&repo, "snap-b")
        .await
        .expect("capture snap-b");

    let between = driver
        .diff_snapshots(&repo, &snap_a.handle, Some(&snap_b.handle), 200)
        .await
        .expect("diff snap-a to snap-b");
    assert_eq!(between.files_changed, 2);
    assert_eq!(between.insertions, 4);
    assert_eq!(between.deletions, 1);
    assert!(!between.truncated);
    assert!(between.diff_text.contains("README.md"));
    assert!(between.diff_text.contains("added.txt"));

    let many_lines: String = (1..=12).map(|i| format!("live line {i}\n")).collect();
    fs::write(repo.join("live.txt"), many_lines).expect("write live");

    let vs_live = driver
        .diff_snapshots(&repo, &snap_b.handle, None, 200)
        .await
        .expect("diff snap-b vs live");
    assert_eq!(vs_live.files_changed, 1);
    assert_eq!(vs_live.insertions, 12);
    assert_eq!(vs_live.deletions, 0);
    assert!(!vs_live.truncated);
    assert!(vs_live.diff_text.contains("live.txt"));

    let truncated = driver
        .diff_snapshots(&repo, &snap_b.handle, None, 3)
        .await
        .expect("truncated diff");
    assert!(truncated.truncated);
    assert!(truncated.diff_text.contains("more lines truncated"));
}

#[tokio::test]
async fn delete_snapshot_removes_ref_and_is_idempotent() {
    let temp = TempDir::new().expect("tempdir");
    let repo = init_repo_with_user_config(temp.path(), "delete-repo");
    let driver = GitWorktreeDriver::with_worktrees_base(temp.path().join("worktrees"));

    let snap = driver
        .capture_snapshot(&repo, "snap-delete")
        .await
        .expect("capture snap-delete");

    let show_before = run_git_env(
        &repo,
        &[
            "show-ref",
            "--verify",
            "--quiet",
            "refs/grein/snapshots/snap-delete",
        ],
        &[],
    );
    assert!(show_before.status.success());

    driver
        .delete_snapshot(&repo, &snap.handle)
        .await
        .expect("first delete");

    let show_after = run_git_env(
        &repo,
        &[
            "show-ref",
            "--verify",
            "--quiet",
            "refs/grein/snapshots/snap-delete",
        ],
        &[],
    );
    assert!(!show_after.status.success(), "snapshot ref must be deleted");

    driver
        .delete_snapshot(&repo, &snap.handle)
        .await
        .expect("second delete must be idempotent");

    let non_snapshot = SnapshotHandle {
        snapshot_id: "main".to_string(),
        backend_is_git: true,
        git_ref: Some("refs/heads/main".to_string()),
        commit_oid: None,
        tree_oid: None,
        shadow_path: None,
    };
    assert!(
        driver.delete_snapshot(&repo, &non_snapshot).await.is_err(),
        "must refuse to delete non-snapshot ref"
    );
}

#[tokio::test]
async fn racy_same_size_overwrite_immediately_after_commit_is_captured_consistently() {
    let temp = TempDir::new().expect("tempdir");
    let repo_raw = temp.path().join("racy-repo");
    fs::create_dir_all(&repo_raw).expect("create repo dir");
    let repo = fs::canonicalize(&repo_raw).expect("canonicalize repo");

    run_git_ok(&repo, &["init"]);
    run_git_ok(&repo, &["checkout", "-b", "main"]);
    run_git_ok(&repo, &["config", "user.name", "Test User"]);
    run_git_ok(&repo, &["config", "user.email", "test@example.com"]);
    let t_racy = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    let set_mtime = |p: &std::path::Path| {
        fs::OpenOptions::new()
            .write(true)
            .open(p)
            .and_then(|f| f.set_modified(t_racy))
            .expect("set mtime");
    };

    fs::write(repo.join("app.txt"), "v1\n").expect("write v1");
    set_mtime(&repo.join("app.txt"));
    run_git_ok(&repo, &["add", "app.txt"]);
    run_git_ok(&repo, &["commit", "-m", "initial"]);

    fs::write(repo.join("app.txt"), "v2\n").expect("overwrite v2");
    set_mtime(&repo.join("app.txt"));
    set_mtime(&repo.join(".git/index"));

    let driver = GitWorktreeDriver::with_worktrees_base(temp.path().join("worktrees"));
    let snap_a = driver
        .capture_snapshot(&repo, "snap-racy-a")
        .await
        .expect("capture snap_a");
    let snap_b = driver
        .capture_snapshot(&repo, "snap-racy-b")
        .await
        .expect("capture snap_b");

    assert!(snap_a.handle.tree_oid.is_some());
    assert_eq!(snap_a.handle.tree_oid, snap_b.handle.tree_oid);

    let head_tree_oid = run_git_ok(&repo, &["rev-parse", "HEAD^{tree}"])
        .trim()
        .to_string();
    assert_ne!(
        snap_a.handle.tree_oid.as_deref(),
        Some(head_tree_oid.as_str()),
        "snapshot tree must differ from HEAD tree"
    );

    let head_handle = SnapshotHandle {
        snapshot_id: "head-base".to_string(),
        backend_is_git: true,
        git_ref: Some("refs/heads/main".to_string()),
        commit_oid: None,
        tree_oid: Some(head_tree_oid),
        shadow_path: None,
    };
    let head_to_snap = driver
        .diff_snapshots(&repo, &head_handle, Some(&snap_a.handle), 200)
        .await
        .expect("diff HEAD tree to snap_a");
    assert!(head_to_snap.files_changed >= 1);
    assert!(head_to_snap.diff_text.contains("app.txt"));
    assert!(head_to_snap.diff_text.contains("-v1"));
    assert!(head_to_snap.diff_text.contains("+v2"));

    fs::write(repo.join("app.txt"), "xx\n").expect("overwrite app with xx");
    set_mtime(&repo.join("app.txt"));
    let live_diff = driver
        .diff_snapshots(&repo, &snap_a.handle, None, 200)
        .await
        .expect("diff snap_a vs live");
    assert!(live_diff.files_changed >= 1);
    assert!(live_diff.diff_text.contains("-v2"));
    assert!(live_diff.diff_text.contains("+xx"));

    let restore_stats = driver
        .restore_snapshot_in_place(&repo, &snap_a.handle)
        .await
        .expect("restore snap_a");
    assert!(!restore_stats.was_noop);
    assert_eq!(
        fs::read_to_string(repo.join("app.txt")).expect("read restored app"),
        "v2\n"
    );
}

#[tokio::test]
async fn diff_git_snapshots_ignores_inherited_git_env_vars() {
    const CHILD_MARKER: &str = "GREIN_TEST_DIFF_GIT_ENV_CHILD";
    const REPO_ENV: &str = "GREIN_TEST_DIFF_GIT_REPO";
    const REF_ENV: &str = "GREIN_TEST_DIFF_GIT_REF";
    const TREE_ENV: &str = "GREIN_TEST_DIFF_GIT_TREE";

    if std::env::var_os(CHILD_MARKER).is_some() {
        let repo = PathBuf::from(std::env::var_os(REPO_ENV).expect("repo env"));
        let git_ref = std::env::var(REF_ENV).expect("ref env");
        let tree_oid = std::env::var(TREE_ENV).expect("tree env");
        let handle = SnapshotHandle {
            snapshot_id: "snap-env".to_string(),
            backend_is_git: true,
            git_ref: Some(git_ref.clone()),
            commit_oid: None,
            tree_oid: Some(tree_oid),
            shadow_path: None,
        };
        let driver = GitWorktreeDriver::new();
        let diff = driver
            .diff_snapshots(&repo, &handle, None, 200)
            .await
            .expect("diff_snapshots must ignore polluted GIT_* env vars");
        assert_eq!(diff.files_changed, 1);
        assert_eq!(diff.insertions, 1);
        assert_eq!(diff.deletions, 1);
        assert!(diff.diff_text.contains("-initial"));
        assert!(diff.diff_text.contains("+updated-under-env"));
        let handle_ref_only = SnapshotHandle {
            snapshot_id: "snap-env".to_string(),
            backend_is_git: true,
            git_ref: Some(git_ref),
            commit_oid: None,
            tree_oid: None,
            shadow_path: None,
        };
        let diff_via_ref = driver
            .diff_snapshots(&repo, &handle_ref_only, None, 200)
            .await
            .expect("diff_snapshots via git_ref must ignore polluted GIT_* env vars");
        assert_eq!(diff_via_ref.files_changed, 1);
        assert_eq!(diff_via_ref.insertions, 1);
        assert_eq!(diff_via_ref.deletions, 1);
        assert!(diff_via_ref.diff_text.contains("-initial"));
        assert!(diff_via_ref.diff_text.contains("+updated-under-env"));
        return;
    }

    let temp = TempDir::new().expect("tempdir");
    let repo = init_repo_with_user_config(temp.path(), "env-git-repo");
    let driver = GitWorktreeDriver::with_worktrees_base(temp.path().join("worktrees"));
    let snap = driver
        .capture_snapshot(&repo, "snap-env")
        .await
        .expect("capture snap-env");
    fs::write(repo.join("README.md"), "updated-under-env\n").expect("mutate readme");

    let bogus_dir = temp.path().join("nonexistent-git-dir");
    let bogus_wt = temp.path().join("nonexistent-work-tree");
    let bogus_common = temp.path().join("nonexistent-common-dir");
    let bogus_index = temp.path().join("nonexistent-index");
    let output = Command::new(std::env::current_exe().expect("current_exe"))
        .args([
            "--exact",
            "diff_git_snapshots_ignores_inherited_git_env_vars",
            "--nocapture",
        ])
        .env(CHILD_MARKER, "1")
        .env(REPO_ENV, &repo)
        .env(REF_ENV, snap.handle.git_ref.as_deref().expect("git_ref"))
        .env(TREE_ENV, snap.handle.tree_oid.as_deref().expect("tree_oid"))
        .env("GIT_DIR", &bogus_dir)
        .env("GIT_WORK_TREE", &bogus_wt)
        .env("GIT_COMMON_DIR", &bogus_common)
        .env("GIT_INDEX_FILE", &bogus_index)
        .output()
        .expect("spawn child test process");

    assert!(
        output.status.success(),
        "child test failed with status {:?}\nstdout:\n{}\nstderr:\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
