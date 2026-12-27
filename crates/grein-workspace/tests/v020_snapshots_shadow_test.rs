mod common;

use std::fs;
use std::sync::Arc;

use common::{init_repo_with_user_config, run_git_ok};
use grein_workspace::{
    GitWorktreeDriver, RoutingWorkspaceIsolator, ShadowCopyIsolator, SnapshotHandle,
    WorkspaceIsolationPort, WorkspaceSnapshotPort,
};
use tempfile::TempDir;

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
    assert!(
        snap1_dir.starts_with(fs::canonicalize(&snapshots_base).unwrap_or(snapshots_base.clone()))
    );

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

    for bad_id in [
        "",
        "-leading",
        "a/b",
        "..",
        "a..b",
        "a.b",
        "a b",
        too_long.as_str(),
    ] {
        assert!(
            git_driver.capture_snapshot(&repo, bad_id).await.is_err(),
            "git driver must reject {bad_id:?}"
        );
        assert!(
            shadow_driver
                .capture_snapshot(&plain, bad_id)
                .await
                .is_err(),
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
    let snap_dir = pre_git_snap
        .handle
        .shadow_path
        .clone()
        .expect("shadow path");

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
