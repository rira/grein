use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use grein_workspace::{
    ApplyPreflightStatus, GitCliInspector, GitInspectorPort, GitWorktreeDriver,
    RoutingWorkspaceIsolator, ShadowCopyIsolator, WorkspaceIsolationPort, WorktreePatchPort,
};
use tempfile::TempDir;

fn run_git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("execute git");
    assert!(
        output.status.success(),
        "git {args:?} failed in {}: {}",
        dir.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn branch_exists(dir: &Path, branch_name: &str) -> bool {
    let ref_name = format!("refs/heads/{branch_name}");
    Command::new("git")
        .args(["show-ref", "--verify", "--quiet", &ref_name])
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .status()
        .expect("run git show-ref")
        .success()
}

fn init_repo_with_files(parent: &Path, name: &str, files: &[(&str, &str)]) -> PathBuf {
    let repo = parent.join(name);
    fs::create_dir_all(&repo).expect("create repo dir");
    run_git(&repo, &["init"]);
    run_git(&repo, &["config", "user.name", "Test User"]);
    run_git(&repo, &["config", "user.email", "test@example.com"]);
    for (rel, content) in files {
        let full = repo.join(rel);
        if let Some(p) = full.parent() {
            fs::create_dir_all(p).expect("create parent dirs");
        }
        fs::write(&full, content).expect("write initial file");
    }
    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-m", "initial"]);
    fs::canonicalize(&repo).expect("canonicalize repo")
}

#[tokio::test]
async fn creates_multiple_worktrees_from_secondary_worktree_parent() {
    let temp = TempDir::new().expect("tempdir");
    let wt_base = temp.path().join("custom-worktrees");
    let repo = init_repo_with_files(temp.path(), "repo", &[("README.md", "base\n")]);

    let inspector = GitCliInspector::new();
    let base_sha = inspector
        .resolve_head_commit(&repo)
        .expect("resolve initial HEAD");
    assert_eq!(inspector.resolve_head_commit(temp.path()), None);

    let driver = GitWorktreeDriver::with_worktrees_base(&wt_base);

    // First create a secondary worktree (simulating user running inside a secondary worktree).
    let parent_wt = driver
        .open_thread_worktree(&repo, "parent-wt", None)
        .expect("open parent secondary worktree");
    assert!(parent_wt.starts_with(fs::canonicalize(&wt_base).unwrap_or(wt_base.clone())));

    // Now create 2 racer worktrees using `parent_wt` (already inside worktrees_base) as primary_root.
    let racer_a = driver
        .create_worktree_at_ref(&parent_wt, "racer-a", "race/racer-a", Some(&base_sha))
        .await
        .expect("create racer-a");
    let racer_b = driver
        .create_worktree_at_ref(&parent_wt, "racer-b", "race/racer-b", Some(&base_sha))
        .await
        .expect("create racer-b");

    assert_ne!(racer_a.path, parent_wt);
    assert_ne!(racer_b.path, parent_wt);
    assert_ne!(racer_a.path, racer_b.path);
    assert_eq!(racer_a.primary_root, repo);
    assert_eq!(racer_b.primary_root, repo);
    assert_eq!(racer_a.branch.as_deref(), Some("race/racer-a"));
    assert_eq!(racer_b.branch.as_deref(), Some("race/racer-b"));
    assert_eq!(
        inspector.resolve_head_commit(&racer_a.path).as_deref(),
        Some(base_sha.as_str())
    );
    assert_eq!(
        inspector.resolve_head_commit(&racer_b.path).as_deref(),
        Some(base_sha.as_str())
    );
}

#[tokio::test]
async fn compute_delta_from_base_counts_committed_unstaged_and_untracked_without_mutating_index() {
    let temp = TempDir::new().expect("tempdir");
    let wt_base = temp.path().join("wt-base");
    let repo = init_repo_with_files(
        temp.path(),
        "repo",
        &[
            ("committed.txt", "alpha\nbeta\n"),
            ("unstaged.txt", "one\ntwo\n"),
        ],
    );

    let inspector = GitCliInspector::new();
    let base_sha = inspector.resolve_head_commit(&repo).expect("HEAD");
    let driver = GitWorktreeDriver::with_worktrees_base(&wt_base);

    let racer = driver
        .create_worktree_at_ref(&repo, "racer-delta", "race/delta", Some(&base_sha))
        .await
        .expect("create racer worktree");

    // 1. Committed change (+1 insertion, -1 deletion)
    fs::write(racer.path.join("committed.txt"), "alpha\nbeta-edited\n").expect("write committed");
    run_git(&racer.path, &["add", "committed.txt"]);
    run_git(&racer.path, &["commit", "-m", "racer commit"]);

    // 2. Unstaged modification (+2 insertions, -1 deletion)
    fs::write(racer.path.join("unstaged.txt"), "one\nthree\nfour\n").expect("write unstaged");

    // 3. Untracked file (+3 insertions)
    fs::write(racer.path.join("brand_new.txt"), "x\ny\nz\n").expect("write untracked");

    let staged_before = run_git(&racer.path, &["diff", "--cached", "--name-only"]);
    assert!(staged_before.trim().is_empty());

    let stats = driver
        .compute_delta_from_base(&racer.path, Some(&base_sha))
        .await
        .expect("compute delta from base");

    assert_eq!(stats.files_changed, 3);
    assert_eq!(stats.insertions, 6);
    assert_eq!(stats.deletions, 2);
    assert!(stats.dirty);

    // Real git index must remain untouched.
    let staged_after = run_git(&racer.path, &["diff", "--cached", "--name-only"]);
    assert!(
        staged_after.trim().is_empty(),
        "real git index must not be mutated, got: {staged_after}"
    );
    let untracked_still_present =
        run_git(&racer.path, &["ls-files", "--others", "--exclude-standard"]);
    assert!(untracked_still_present.contains("brand_new.txt"));

    // Clean base_ref=None fallback on committed-only clean worktree reports dirty=false.
    let clean_racer = driver
        .create_worktree_at_ref(&repo, "racer-clean", "race/clean", Some(&base_sha))
        .await
        .expect("create clean racer");
    fs::write(clean_racer.path.join("committed.txt"), "alpha\ngamma\n").expect("write");
    run_git(&clean_racer.path, &["add", "committed.txt"]);
    run_git(&clean_racer.path, &["commit", "-m", "clean commit"]);

    let clean_stats = driver
        .compute_delta_from_base(&clean_racer.path, Some(&base_sha))
        .await
        .expect("compute delta for committed clean worktree");
    assert_eq!(clean_stats.files_changed, 1);
    assert_eq!(clean_stats.insertions, 1);
    assert_eq!(clean_stats.deletions, 1);
    assert!(!clean_stats.dirty);
}

#[tokio::test]
async fn preview_and_apply_3way_handle_clean_moved_conflict_and_dirty_target() {
    let temp = TempDir::new().expect("tempdir");
    let wt_base = temp.path().join("wt-base");
    let initial_lines = (1..=14)
        .map(|i| format!("line-{i}"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    let repo = init_repo_with_files(temp.path(), "repo", &[("shared.txt", &initial_lines)]);

    let inspector = GitCliInspector::new();
    let base_sha = inspector.resolve_head_commit(&repo).expect("HEAD");
    let driver = GitWorktreeDriver::with_worktrees_base(&wt_base);

    let racer_clean = driver
        .create_worktree_at_ref(&repo, "racer-clean", "race/clean-apply", Some(&base_sha))
        .await
        .expect("create clean racer");
    let racer_moved = driver
        .create_worktree_at_ref(&repo, "racer-moved", "race/moved-apply", Some(&base_sha))
        .await
        .expect("create moved racer");
    let racer_conflict = driver
        .create_worktree_at_ref(
            &repo,
            "racer-conflict",
            "race/conflict-apply",
            Some(&base_sha),
        )
        .await
        .expect("create conflict racer");

    // Clean racer adds a new file.
    fs::write(racer_clean.path.join("added.txt"), "hello\n").expect("write added");
    let clean_preview = driver
        .preview_apply_3way(&repo, Some(&base_sha), &racer_clean.path)
        .await
        .expect("preview clean");
    assert_eq!(clean_preview.status, ApplyPreflightStatus::Clean);
    assert!(!clean_preview.target_head_moved);

    // Dirty target detection and refusal.
    fs::write(repo.join("dirty.tmp"), "uncommitted\n").expect("dirty target");
    let dirty_preview = driver
        .preview_apply_3way(&repo, Some(&base_sha), &racer_clean.path)
        .await
        .expect("preview dirty");
    assert_eq!(
        dirty_preview.status,
        ApplyPreflightStatus::DirtyTarget { dirty_files: 1 }
    );
    assert!(driver
        .apply_winner_3way(&repo, Some(&base_sha), &racer_clean.path, false)
        .await
        .is_err());
    fs::remove_file(repo.join("dirty.tmp")).expect("clean dirty.tmp");

    // Clean apply succeeds.
    let clean_outcome = driver
        .apply_winner_3way(&repo, Some(&base_sha), &racer_clean.path, false)
        .await
        .expect("apply clean");
    assert!(clean_outcome.applied);
    assert_eq!(clean_outcome.files_changed, 1);
    assert!(clean_outcome.conflicting_files.is_empty());
    assert_eq!(
        fs::read_to_string(repo.join("added.txt")).expect("read added.txt"),
        "hello\n"
    );
    // Clean up added.txt on target before advancing target HEAD.
    run_git(&repo, &["reset", "--hard", "HEAD"]);
    let _ = fs::remove_file(repo.join("added.txt"));

    // Advance target HEAD at top of shared.txt (line 1).
    let target_edited = initial_lines.replacen("line-1\n", "line-1-target\n", 1);
    fs::write(repo.join("shared.txt"), &target_edited).expect("edit target top");
    run_git(&repo, &["add", "shared.txt"]);
    run_git(&repo, &["commit", "-m", "target moved"]);

    // Non-overlapping edit at bottom of shared.txt (line 14) in racer_moved.
    let moved_edited = initial_lines.replacen("line-14\n", "line-14-racer\n", 1);
    fs::write(racer_moved.path.join("shared.txt"), &moved_edited).expect("edit racer bottom");

    let moved_preview = driver
        .preview_apply_3way(&repo, Some(&base_sha), &racer_moved.path)
        .await
        .expect("preview moved non-overlapping");
    assert_eq!(moved_preview.status, ApplyPreflightStatus::Clean);
    assert!(moved_preview.target_head_moved);

    let moved_outcome = driver
        .apply_winner_3way(&repo, Some(&base_sha), &racer_moved.path, false)
        .await
        .expect("apply moved non-overlapping");
    assert!(moved_outcome.applied);
    assert!(moved_outcome.conflicting_files.is_empty());
    let merged_text = fs::read_to_string(repo.join("shared.txt")).expect("read merged");
    assert!(merged_text.contains("line-1-target"));
    assert!(merged_text.contains("line-14-racer"));

    // Reset target working tree and index to clean committed state (without line-14-racer) for conflict test.
    run_git(&repo, &["checkout", "HEAD", "--", "shared.txt"]);

    // Overlapping edit at top of shared.txt (line 1) in racer_conflict.
    let conflict_edited = initial_lines.replacen("line-1\n", "line-1-conflict\n", 1);
    fs::write(racer_conflict.path.join("shared.txt"), &conflict_edited)
        .expect("edit racer conflict");

    let conflict_preview = driver
        .preview_apply_3way(&repo, Some(&base_sha), &racer_conflict.path)
        .await
        .expect("preview conflict");
    assert!(conflict_preview.target_head_moved);
    match conflict_preview.status {
        ApplyPreflightStatus::Conflicts(files) => {
            assert!(files.contains(&"shared.txt".to_string()), "got: {files:?}");
        }
        other => panic!("expected Conflicts, got {other:?}"),
    }

    let conflict_outcome = driver
        .apply_winner_3way(&repo, Some(&base_sha), &racer_conflict.path, false)
        .await
        .expect("apply conflicting 3-way");
    assert!(conflict_outcome.applied);
    assert_eq!(
        conflict_outcome.conflicting_files,
        vec!["shared.txt".to_string()]
    );
    let conflicted_content =
        fs::read_to_string(repo.join("shared.txt")).expect("read conflicted shared.txt");
    assert!(
        conflicted_content.contains("<<<<<<<") && conflicted_content.contains(">>>>>>>"),
        "expected conflict markers in:\n{conflicted_content}"
    );
}

#[tokio::test]
async fn remove_worktree_deletes_temporary_branch_under_custom_worktrees_base() {
    let temp = TempDir::new().expect("tempdir");
    let custom_wt_base = temp.path().join("custom-wt-base");
    let repo = init_repo_with_files(temp.path(), "repo", &[("file.txt", "initial\n")]);

    let inspector = GitCliInspector::new();
    let base_sha = inspector.resolve_head_commit(&repo).expect("HEAD");
    let driver = GitWorktreeDriver::with_worktrees_base(&custom_wt_base);

    let racer = driver
        .create_worktree_at_ref(&repo, "racer-rm", "race/racer-rm", Some(&base_sha))
        .await
        .expect("create racer");
    assert!(branch_exists(&repo, "race/racer-rm"));

    fs::write(racer.path.join("untracked.txt"), "temp\n").expect("write untracked");

    let deleted_branch = driver
        .remove_worktree(&repo, &racer.path, true, true)
        .expect("force remove worktree and branch");
    assert_eq!(deleted_branch.as_deref(), Some("race/racer-rm"));
    assert!(!racer.path.exists());
    assert!(
        !branch_exists(&repo, "race/racer-rm"),
        "temporary racer branch must be deleted under custom worktrees_base"
    );
}

#[tokio::test]
async fn routing_isolator_delegates_patch_port_for_git_and_shadow_workspaces() {
    let temp = TempDir::new().expect("tempdir");
    let wt_base = temp.path().join("wt-base");
    let shadow_base = temp.path().join("shadow-base");

    let git_repo = init_repo_with_files(temp.path(), "git-proj", &[("app.txt", "v1\n")]);
    let plain_dir = temp.path().join("plain-proj");
    fs::create_dir_all(&plain_dir).expect("mkdir plain");
    fs::write(plain_dir.join("notes.txt"), "line1\nline2\n").expect("write notes");
    let plain_dir = fs::canonicalize(&plain_dir).expect("canon plain");

    let router = RoutingWorkspaceIsolator::with_drivers(
        Arc::new(GitWorktreeDriver::with_worktrees_base(&wt_base)),
        Arc::new(ShadowCopyIsolator::with_shadow_base(&shadow_base)),
    );

    let shadow_racer = router
        .create_worktree_at_ref(&plain_dir, "shadow-racer", "ignored-branch", None)
        .await
        .expect("create shadow racer");
    assert_eq!(shadow_racer.branch, None);

    fs::write(
        shadow_racer.path.join("notes.txt"),
        "line1\nline2-edited\nline3\n",
    )
    .expect("edit shadow");
    let shadow_delta = router
        .compute_delta_from_base(&shadow_racer.path, None)
        .await
        .expect("compute shadow delta");
    assert_eq!(shadow_delta.files_changed, 1);
    assert_eq!(shadow_delta.insertions, 2);
    assert_eq!(shadow_delta.deletions, 1);
    assert!(shadow_delta.dirty);

    let shadow_preview = router
        .preview_apply_3way(&plain_dir, None, &shadow_racer.path)
        .await
        .expect("preview shadow");
    assert_eq!(shadow_preview.status, ApplyPreflightStatus::Clean);
    assert!(!shadow_preview.target_head_moved);

    let shadow_outcome = router
        .apply_winner_3way(&plain_dir, None, &shadow_racer.path, false)
        .await
        .expect("apply shadow");
    assert!(shadow_outcome.applied);
    assert_eq!(shadow_outcome.files_changed, 1);
    assert_eq!(
        fs::read_to_string(plain_dir.join("notes.txt")).expect("read applied"),
        "line1\nline2-edited\nline3\n"
    );

    // Git routing smoke check
    let git_racer = router
        .create_worktree_at_ref(&git_repo, "git-racer", "race/git-racer", None)
        .await
        .expect("create git racer");
    assert_eq!(git_racer.branch.as_deref(), Some("race/git-racer"));
}

#[tokio::test]
async fn apply_winner_3way_succeeds_when_diff_noprefix_is_enabled() {
    let temp = TempDir::new().expect("tempdir");
    let wt_base = temp.path().join("wt-base");
    let repo = init_repo_with_files(temp.path(), "repo", &[("file.txt", "before\n")]);
    run_git(&repo, &["config", "diff.noprefix", "true"]);
    run_git(&repo, &["config", "diff.mnemonicPrefix", "true"]);

    let inspector = GitCliInspector::new();
    let base_sha = inspector.resolve_head_commit(&repo).expect("HEAD");
    let driver = GitWorktreeDriver::with_worktrees_base(&wt_base);

    let racer = driver
        .create_worktree_at_ref(&repo, "racer-noprefix", "race/noprefix", Some(&base_sha))
        .await
        .expect("create racer");

    fs::write(racer.path.join("file.txt"), "after\n").expect("edit racer file");

    let preview = driver
        .preview_apply_3way(&repo, Some(&base_sha), &racer.path)
        .await
        .expect("preview with diff.noprefix=true");
    assert_eq!(preview.status, ApplyPreflightStatus::Clean);

    let outcome = driver
        .apply_winner_3way(&repo, Some(&base_sha), &racer.path, false)
        .await
        .expect("apply with diff.noprefix=true");
    assert!(outcome.applied);
    assert_eq!(outcome.files_changed, 1);
    assert!(outcome.conflicting_files.is_empty());
    assert_eq!(
        fs::read_to_string(repo.join("file.txt")).expect("read applied file"),
        "after\n"
    );
}

#[tokio::test]
async fn apply_winner_3way_resolves_symbolic_head_base_ref_when_racer_commits() {
    let temp = TempDir::new().expect("tempdir");
    let wt_base = temp.path().join("wt-base");
    let repo = init_repo_with_files(temp.path(), "repo", &[("tracked.txt", "v1\n")]);

    let driver = GitWorktreeDriver::with_worktrees_base(&wt_base);
    let racer = driver
        .create_worktree_at_ref(&repo, "racer-head-sym", "race/head-sym", None)
        .await
        .expect("create racer");

    fs::write(racer.path.join("tracked.txt"), "v2\n").expect("edit tracked");
    fs::write(racer.path.join("new_committed.txt"), "committed\n").expect("write new file");
    run_git(&racer.path, &["add", "."]);
    run_git(&racer.path, &["commit", "-m", "racer committed change"]);

    let preview = driver
        .preview_apply_3way(&repo, Some("HEAD"), &racer.path)
        .await
        .expect("preview with symbolic HEAD");
    assert_eq!(preview.status, ApplyPreflightStatus::Clean);
    assert!(!preview.target_head_moved);

    let outcome = driver
        .apply_winner_3way(&repo, Some("HEAD"), &racer.path, false)
        .await
        .expect("apply with symbolic HEAD");
    assert!(outcome.applied);
    assert_eq!(outcome.files_changed, 2);
    assert!(outcome.conflicting_files.is_empty());
    assert_eq!(
        fs::read_to_string(repo.join("tracked.txt")).expect("read tracked"),
        "v2\n"
    );
    assert_eq!(
        fs::read_to_string(repo.join("new_committed.txt")).expect("read new file"),
        "committed\n"
    );
}
