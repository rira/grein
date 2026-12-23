use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use grein_workspace::{
    GitWorktreeDriver, RoutingWorkspaceIsolator, ShadowCopyIsolator, SnapshotHandle,
    WorkspaceIsolationPort, WorkspaceSnapshotPort,
};
use tempfile::TempDir;

fn run_git_env(dir: &Path, args: &[&str], extra_env: &[(&str, &str)]) -> std::process::Output {
    let mut cmd = Command::new("git");
    cmd.args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0");
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    cmd.output().expect("execute git")
}

fn run_git_ok(dir: &Path, args: &[&str]) -> String {
    let out = run_git_env(dir, args, &[]);
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn commit_without_repo_user_config(dir: &Path, msg: &str) {
    let out = run_git_env(
        dir,
        &["commit", "-m", msg],
        &[
            ("GIT_AUTHOR_NAME", "Setup"),
            ("GIT_AUTHOR_EMAIL", "setup@local"),
            ("GIT_COMMITTER_NAME", "Setup"),
            ("GIT_COMMITTER_EMAIL", "setup@local"),
        ],
    );
    assert!(
        out.status.success(),
        "git commit failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn init_repo_without_user_config(parent: &Path, name: &str) -> PathBuf {
    let repo = parent.join(name);
    fs::create_dir_all(&repo).expect("create repo dir");
    run_git_ok(&repo, &["init"]);
    fs::write(repo.join("tracked.txt"), "base line\n").expect("write tracked");
    run_git_ok(&repo, &["add", "tracked.txt"]);
    commit_without_repo_user_config(&repo, "initial");
    fs::canonicalize(&repo).expect("canonicalize repo")
}

fn init_repo_with_user_config(parent: &Path, name: &str) -> PathBuf {
    let repo = parent.join(name);
    fs::create_dir_all(&repo).expect("create repo dir");
    run_git_ok(&repo, &["init"]);
    run_git_ok(&repo, &["config", "user.name", "Test User"]);
    run_git_ok(&repo, &["config", "user.email", "test@example.com"]);
    fs::write(repo.join("README.md"), "initial\n").expect("write readme");
    run_git_ok(&repo, &["add", "."]);
    run_git_ok(&repo, &["commit", "-m", "initial"]);
    fs::canonicalize(&repo).expect("canonicalize repo")
}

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
    assert_eq!(captured.base_head_oid.as_deref(), Some(head_before.as_str()));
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
    let ref_oid = run_git_ok(&repo, &["rev-parse", "--verify", "refs/grein/snapshots/snap-no-user_1"]);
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
    assert!(forked.path.starts_with(fs::canonicalize(&worktrees_base).unwrap_or(worktrees_base)));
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
        &["show-ref", "--verify", "--quiet", "refs/grein/snapshots/snap-delete"],
        &[],
    );
    assert!(show_before.status.success());

    driver
        .delete_snapshot(&repo, &snap.handle)
        .await
        .expect("first delete");

    let show_after = run_git_env(
        &repo,
        &["show-ref", "--verify", "--quiet", "refs/grein/snapshots/snap-delete"],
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
async fn shadow_and_routing_isolator_full_snapshot_cycle() {
    let temp = TempDir::new().expect("tempdir");
    let plain = temp.path().join("plain-ws");
    fs::create_dir_all(plain.join("sub")).expect("mkdir plain");
    fs::write(plain.join("app.txt"), "initial app\n").expect("write app");
    fs::write(plain.join("sub/data.txt"), "sub data\n").expect("write sub data");
    let plain = fs::canonicalize(&plain).expect("canon plain");

    let git_repo = init_repo_with_user_config(temp.path(), "git-ws");

    let shadow_base = temp.path().join("cache/shadow");
    let snapshots_base = temp.path().join("cache/custom-snapshots");
    let git_driver = Arc::new(GitWorktreeDriver::with_worktrees_base(
        temp.path().join("data/worktrees"),
    ));
    let shadow_driver = Arc::new(ShadowCopyIsolator::with_shadow_base(&shadow_base));

    let router = RoutingWorkspaceIsolator::with_drivers(git_driver, shadow_driver)
        .with_snapshots_base_dir(&snapshots_base);
    let snapshot_port: Arc<dyn WorkspaceSnapshotPort> = Arc::new(router.clone());

    let snap1 = snapshot_port
        .capture_snapshot(&plain, "shadow-snap-1")
        .await
        .expect("capture shadow snap-1");
    assert!(!snap1.handle.backend_is_git);
    let snap1_dir = snap1.handle.shadow_path.clone().expect("shadow path");
    assert!(snap1_dir.starts_with(fs::canonicalize(&snapshots_base).unwrap_or(snapshots_base.clone())));

    fs::write(plain.join("app.txt"), "edited app\nsecond line\n").expect("edit app");
    fs::remove_file(plain.join("sub/data.txt")).expect("remove sub data");
    fs::write(plain.join("extra.txt"), "extra file\n").expect("write extra");

    let snap2 = snapshot_port
        .capture_snapshot(&plain, "shadow-snap-2")
        .await
        .expect("capture shadow snap-2");

    let diff_snaps = snapshot_port
        .diff_snapshots(&plain, &snap1.handle, Some(&snap2.handle), 100)
        .await
        .expect("diff shadow snapshots");
    assert_eq!(diff_snaps.files_changed, 3);
    assert!(diff_snaps.insertions >= 2);
    assert!(diff_snaps.deletions >= 2);
    assert!(!diff_snaps.truncated);
    assert!(diff_snaps.diff_text.contains("app.txt"));

    let diff_live = snapshot_port
        .diff_snapshots(&plain, &snap1.handle, None, 100)
        .await
        .expect("diff shadow snapshot vs live");
    assert_eq!(diff_live.files_changed, 3);

    let forked = snapshot_port
        .fork_worktree_from_snapshot(&plain, &snap1.handle, "forked-shadow", "ignored")
        .await
        .expect("fork shadow worktree");
    assert_eq!(forked.primary_root, plain);
    assert_eq!(
        fs::read_to_string(forked.path.join("app.txt")).expect("read forked app"),
        "initial app\n"
    );
    assert_eq!(
        fs::read_to_string(forked.path.join("sub/data.txt")).expect("read forked sub"),
        "sub data\n"
    );
    assert!(!forked.path.join("extra.txt").exists());

    fs::write(forked.path.join("app.txt"), "fork edit\n").expect("edit forked");
    let preview = router.diff_preview(&forked.path, 50);
    assert!(preview.contains("+fork edit"), "preview:\n{preview}");

    let restore_stats = snapshot_port
        .restore_snapshot_in_place(&plain, &snap1.handle)
        .await
        .expect("restore shadow snap-1");
    assert!(!restore_stats.was_noop);
    assert_eq!(restore_stats.files_restored, 2);
    assert_eq!(restore_stats.files_removed, 1);
    assert_eq!(
        fs::read_to_string(plain.join("app.txt")).expect("read restored app"),
        "initial app\n"
    );
    assert_eq!(
        fs::read_to_string(plain.join("sub/data.txt")).expect("read restored sub"),
        "sub data\n"
    );
    assert!(!plain.join("extra.txt").exists());

    let noop_stats = snapshot_port
        .restore_snapshot_in_place(&plain, &snap1.handle)
        .await
        .expect("second shadow restore should be noop");
    assert!(noop_stats.was_noop);

    snapshot_port
        .delete_snapshot(&plain, &snap1.handle)
        .await
        .expect("delete shadow snap-1");
    assert!(!snap1_dir.exists());
    snapshot_port
        .delete_snapshot(&plain, &snap1.handle)
        .await
        .expect("idempotent delete shadow snap-1");

    let git_snap = snapshot_port
        .capture_snapshot(&git_repo, "routed-git-snap")
        .await
        .expect("routed git capture");
    assert!(git_snap.handle.backend_is_git);
    snapshot_port
        .delete_snapshot(&git_repo, &git_snap.handle)
        .await
        .expect("routed git delete");
}

#[tokio::test]
async fn rejects_invalid_snapshot_ids_on_both_drivers() {
    let temp = TempDir::new().expect("tempdir");
    let repo = init_repo_with_user_config(temp.path(), "invalid-id-repo");
    let plain = temp.path().join("plain-dir");
    fs::create_dir_all(&plain).expect("mkdir plain");

    let git_driver = GitWorktreeDriver::with_worktrees_base(temp.path().join("worktrees"));
    let shadow_driver = ShadowCopyIsolator::with_shadow_base(temp.path().join("shadow"));
    let too_long = "a".repeat(129);

    for bad_id in ["", "-leading", "a/b", "..", "a..b", "a.b", "a b", too_long.as_str()] {
        assert!(
            git_driver.capture_snapshot(&repo, bad_id).await.is_err(),
            "git driver must reject {bad_id:?}"
        );
        assert!(
            shadow_driver.capture_snapshot(&plain, bad_id).await.is_err(),
            "shadow driver must reject {bad_id:?}"
        );
    }
}

#[tokio::test]
async fn routing_resolves_pre_git_shadow_handles_after_git_init_and_rejects_mixed_diff() {
    let temp = TempDir::new().expect("tempdir");
    let ws = temp.path().join("upgraded-ws");
    fs::create_dir_all(&ws).expect("mkdir ws");
    fs::write(ws.join("notes.txt"), "before git init\n").expect("write notes");
    let ws = fs::canonicalize(&ws).expect("canon ws");

    let shadow_base = temp.path().join("cache/shadow");
    let snapshots_base = temp.path().join("cache/snapshots");
    let git_driver = Arc::new(GitWorktreeDriver::with_worktrees_base(
        temp.path().join("data/worktrees"),
    ));
    let shadow_driver = Arc::new(ShadowCopyIsolator::with_shadow_base(&shadow_base));
    let router = RoutingWorkspaceIsolator::with_collaborators(git_driver, shadow_driver)
        .with_snapshots_base_dir(&snapshots_base);

    let pre_git_snap = router
        .capture_snapshot(&ws, "pre-git-snap")
        .await
        .expect("capture shadow snapshot");
    assert!(!pre_git_snap.handle.backend_is_git);
    let snap_dir = pre_git_snap.handle.shadow_path.clone().expect("shadow path");

    // Initialize git in the workspace after capturing the ShadowCopy snapshot.
    run_git_ok(&ws, &["init"]);
    run_git_ok(&ws, &["config", "user.name", "Test User"]);
    run_git_ok(&ws, &["config", "user.email", "test@example.com"]);
    fs::write(ws.join("notes.txt"), "after git init\n").expect("mutate notes");
    fs::write(ws.join("tracked.txt"), "git file\n").expect("write tracked");
    run_git_ok(&ws, &["add", "."]);
    run_git_ok(&ws, &["commit", "-m", "init"]);

    let post_git_snap = router
        .capture_snapshot(&ws, "post-git-snap")
        .await
        .expect("capture git snapshot");
    assert!(post_git_snap.handle.backend_is_git);

    let mixed_err = router
        .diff_snapshots(&ws, &pre_git_snap.handle, Some(&post_git_snap.handle), 50)
        .await
        .expect_err("mixed-backend diff must be rejected");
    assert!(mixed_err.to_string().contains("different backends"));

    let diff_live = router
        .diff_snapshots(&ws, &pre_git_snap.handle, None, 50)
        .await
        .expect("diff pre-git shadow handle after git init");
    assert!(diff_live.diff_text.contains("-before git init"));
    assert!(diff_live.diff_text.contains("+after git init"));

    let forked = router
        .fork_worktree_from_snapshot(&ws, &pre_git_snap.handle, "fork-pre-git", "ignored")
        .await
        .expect("fork pre-git shadow handle after git init");
    assert!(forked
        .path
        .starts_with(fs::canonicalize(&shadow_base).unwrap_or(shadow_base)));
    assert_eq!(
        fs::read_to_string(forked.path.join("notes.txt")).expect("read forked notes"),
        "before git init\n"
    );

    let restored = router
        .restore_snapshot_in_place(&ws, &pre_git_snap.handle)
        .await
        .expect("restore pre-git shadow handle after git init");
    assert!(!restored.was_noop);
    assert_eq!(
        fs::read_to_string(ws.join("notes.txt")).expect("read restored notes"),
        "before git init\n"
    );
    assert!(!ws.join("tracked.txt").exists());
    assert!(ws.join(".git").is_dir());

    router
        .delete_snapshot(&ws, &pre_git_snap.handle)
        .await
        .expect("delete pre-git shadow handle after git init");
    assert!(!snap_dir.exists());
}

#[tokio::test]
async fn shadow_delete_snapshot_enforces_path_containment_and_env_cache_excludes() {
    let temp = TempDir::new().expect("tempdir");
    let ws = temp.path().join("plain-ws");
    let custom_cache = ws.join(".custom-grein-cache");
    let outside_dir = temp.path().join("outside");
    fs::create_dir_all(&ws).expect("mkdir ws");
    fs::create_dir_all(&custom_cache).expect("mkdir custom cache");
    fs::create_dir_all(&outside_dir).expect("mkdir outside");
    fs::write(ws.join("doc.txt"), "v1\n").expect("write doc");
    fs::write(custom_cache.join("keep.txt"), "cache data\n").expect("write cache file");
    let ws = fs::canonicalize(&ws).expect("canon ws");
    let custom_cache_str = fs::canonicalize(&custom_cache)
        .expect("canon cache")
        .to_string_lossy()
        .into_owned();

    let outside_victim = outside_dir.join("evil-snap");
    fs::create_dir_all(&outside_victim).expect("mkdir outside victim");
    fs::write(outside_victim.join("precious.txt"), "keep\n").expect("write precious");

    let in_ws_victim = ws.join("ws-victim");
    fs::create_dir_all(&in_ws_victim).expect("mkdir ws victim");
    fs::write(in_ws_victim.join("keep.txt"), "keep\n").expect("write ws victim");

    let isolator = ShadowCopyIsolator::with_env_lookup(Arc::new(move |key| match key {
        "GREIN_CACHE_DIR" => Some(custom_cache_str.clone()),
        _ => None,
    }));

    // Outside path with matching filename must be rejected without deletion.
    let evil_outside_handle = SnapshotHandle {
        snapshot_id: "evil-snap".to_string(),
        backend_is_git: false,
        git_ref: None,
        commit_oid: None,
        tree_oid: None,
        shadow_path: Some(outside_victim.clone()),
    };
    assert!(isolator
        .delete_snapshot(&ws, &evil_outside_handle)
        .await
        .is_err());
    assert!(outside_victim.join("precious.txt").is_file());

    // Workspace subdirectory with matching filename must be rejected without deletion.
    let evil_ws_handle = SnapshotHandle {
        snapshot_id: "ws-victim".to_string(),
        backend_is_git: false,
        git_ref: None,
        commit_oid: None,
        tree_oid: None,
        shadow_path: Some(in_ws_victim.clone()),
    };
    assert!(isolator
        .delete_snapshot(&ws, &evil_ws_handle)
        .await
        .is_err());
    assert!(in_ws_victim.join("keep.txt").is_file());

    // Restore via env_lookup isolator must preserve custom GREIN_CACHE_DIR inside workspace.
    let snap = isolator
        .capture_snapshot(&ws, "env-cache-snap")
        .await
        .expect("capture env cache snap");
    fs::write(ws.join("doc.txt"), "v2\n").expect("mutate doc");
    fs::write(ws.join("stray.txt"), "remove-me\n").expect("write stray");

    let stats = isolator
        .restore_snapshot_in_place(&ws, &snap.handle)
        .await
        .expect("restore env cache snap");
    assert!(!stats.was_noop);
    assert_eq!(fs::read_to_string(ws.join("doc.txt")).unwrap(), "v1\n");
    assert!(!ws.join("stray.txt").exists());
    assert_eq!(
        fs::read_to_string(ws.join(".custom-grein-cache/keep.txt")).unwrap(),
        "cache data\n"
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

    // Construct a deterministic racy-git state: identical byte length and identical mtime on both worktree file and .git/index.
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
async fn diff_snapshots_identical_tree_and_binary_file_changes() {
    let temp = TempDir::new().expect("tempdir");
    let repo = init_repo_with_user_config(temp.path(), "bin-git-repo");
    fs::write(repo.join("blob.bin"), b"\x00\x01\x02\xff").expect("write git bin v1");

    let git_driver = GitWorktreeDriver::with_worktrees_base(temp.path().join("worktrees"));
    let git_snap = git_driver
        .capture_snapshot(&repo, "git-bin-1")
        .await
        .expect("capture git bin snap");

    let git_clean = git_driver
        .diff_snapshots(&repo, &git_snap.handle, None, 100)
        .await
        .expect("diff clean git snapshot");
    assert_eq!(git_clean.files_changed, 0);
    assert_eq!(git_clean.insertions, 0);
    assert_eq!(git_clean.deletions, 0);
    assert_eq!(git_clean.diff_text, "");

    fs::write(repo.join("blob.bin"), b"\x00\x01\x03\xfe").expect("write git bin v2");
    let git_bin = git_driver
        .diff_snapshots(&repo, &git_snap.handle, None, 100)
        .await
        .expect("diff binary git snapshot");
    assert_eq!(git_bin.files_changed, 1);
    assert!(!git_bin.diff_text.is_empty());
    assert!(
        git_bin.diff_text.to_ascii_lowercase().contains("binary"),
        "expected binary diff note, got:\n{}",
        git_bin.diff_text
    );

    let plain = temp.path().join("bin-plain-ws");
    fs::create_dir_all(&plain).expect("mkdir plain");
    fs::write(plain.join("blob.bin"), b"\x00\x01\x02\xff").expect("write plain bin v1");
    let plain = fs::canonicalize(&plain).expect("canon plain");

    let shadow_driver = ShadowCopyIsolator::with_shadow_base(temp.path().join("cache/shadow"));
    let shadow_snap = shadow_driver
        .capture_snapshot(&plain, "shadow-bin-1")
        .await
        .expect("capture shadow bin snap");

    let shadow_clean = shadow_driver
        .diff_snapshots(&plain, &shadow_snap.handle, None, 100)
        .await
        .expect("diff clean shadow snapshot");
    assert_eq!(shadow_clean.files_changed, 0);
    assert_eq!(shadow_clean.insertions, 0);
    assert_eq!(shadow_clean.deletions, 0);
    assert_eq!(shadow_clean.diff_text, "");

    fs::write(plain.join("blob.bin"), b"\x00\x01\x03\xfe").expect("write plain bin v2");
    let shadow_bin = shadow_driver
        .diff_snapshots(&plain, &shadow_snap.handle, None, 100)
        .await
        .expect("diff binary shadow snapshot");
    assert_eq!(shadow_bin.files_changed, 1);
    assert!(!shadow_bin.diff_text.is_empty());
    assert!(
        shadow_bin.diff_text.to_ascii_lowercase().contains("binary"),
        "expected binary diff note, got:\n{}",
        shadow_bin.diff_text
    );
}

#[tokio::test]
async fn shadow_diff_snapshots_excludes_in_workspace_cache_dir_and_compares_stored_snapshots() {
    let temp = TempDir::new().expect("tempdir");
    let ws = temp.path().join("plain-ws");
    let custom_cache = ws.join(".custom-grein-cache");
    fs::create_dir_all(&ws).expect("mkdir ws");
    fs::create_dir_all(&custom_cache).expect("mkdir custom cache");
    fs::write(ws.join("doc.txt"), "v1\n").expect("write doc");
    fs::write(custom_cache.join("noise.txt"), "cache noise\n").expect("write cache noise");
    let ws = fs::canonicalize(&ws).expect("canon ws");
    let custom_cache_str = fs::canonicalize(&custom_cache)
        .expect("canon cache")
        .to_string_lossy()
        .into_owned();

    let isolator = ShadowCopyIsolator::with_env_lookup(Arc::new(move |key| match key {
        "GREIN_CACHE_DIR" => Some(custom_cache_str.clone()),
        _ => None,
    }));

    let snap_1 = isolator
        .capture_snapshot(&ws, "cache-diff-1")
        .await
        .expect("capture snap 1");

    let clean_live = isolator
        .diff_snapshots(&ws, &snap_1.handle, None, 100)
        .await
        .expect("diff clean live");
    assert_eq!(clean_live.files_changed, 0);
    assert_eq!(clean_live.insertions, 0);
    assert_eq!(clean_live.deletions, 0);
    assert_eq!(clean_live.diff_text, "");

    fs::write(ws.join("doc.txt"), "v2\n").expect("mutate doc");
    fs::write(custom_cache.join("more-noise.txt"), "extra cache file\n")
        .expect("write extra cache noise");

    let live_diff = isolator
        .diff_snapshots(&ws, &snap_1.handle, None, 100)
        .await
        .expect("diff live with in-workspace cache");
    assert_eq!(live_diff.files_changed, 1);
    assert_eq!(live_diff.insertions, 1);
    assert_eq!(live_diff.deletions, 1);
    assert!(live_diff.diff_text.contains("doc.txt"));
    assert!(!live_diff.diff_text.contains(".custom-grein-cache"));

    let snap_2 = isolator
        .capture_snapshot(&ws, "cache-diff-2")
        .await
        .expect("capture snap 2");
    let pair_diff = isolator
        .diff_snapshots(&ws, &snap_1.handle, Some(&snap_2.handle), 100)
        .await
        .expect("diff stored snapshots inside workspace cache");
    assert_eq!(pair_diff.files_changed, 1);
    assert_eq!(pair_diff.insertions, 1);
    assert_eq!(pair_diff.deletions, 1);
    assert!(pair_diff.diff_text.contains("-v1"));
    assert!(pair_diff.diff_text.contains("+v2"));
    assert!(!pair_diff.diff_text.contains(".custom-grein-cache"));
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
            git_ref: Some(git_ref.clone()),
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
