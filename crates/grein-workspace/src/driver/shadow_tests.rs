use super::ShadowCopyIsolator;
use crate::port::WorkspaceIsolationPort;
use std::fs;
use std::sync::Arc;
use tempfile::TempDir;

#[test]
fn env_lookup_seam_isolates_shadow_base_without_mutating_process_env() {
    let temp = TempDir::new().expect("tempdir");
    let ws = temp.path().join("plain-ws");
    let cache_dir = temp.path().join("custom-cache");
    fs::create_dir_all(&ws).expect("mkdir ws");
    fs::write(ws.join("file.txt"), "one\n").expect("write");

    let cache_str = cache_dir.to_string_lossy().into_owned();
    let isolator = ShadowCopyIsolator::with_env_lookup(Arc::new(move |key| match key {
        "GREIN_CACHE_DIR" => Some(cache_str.clone()),
        _ => None,
    }));

    let shadow = isolator
        .open_thread_worktree(&ws, "t-env-seam", None)
        .expect("open shadow");
    let canon_cache = fs::canonicalize(&cache_dir).unwrap_or(cache_dir);
    assert!(shadow.starts_with(canon_cache.join("shadow")));
}

#[cfg(unix)]
#[test]
fn resolve_contained_snapshot_path_rejects_symlink_expected_dir_and_allows_missing_parent_on_delete(
) {
    use crate::port::SnapshotHandle;
    use std::os::unix::fs::symlink;

    let temp = TempDir::new().expect("tempdir");
    let ws = temp.path().join("ws");
    let (real_snaps, real_base, snaps_base) = (
        temp.path().join("real-snaps"),
        temp.path().join("real-base"),
        temp.path().join("snaps-base"),
    );
    fs::create_dir_all(&ws).expect("mkdir ws");
    fs::create_dir_all(&real_snaps).expect("mkdir real snaps");
    fs::create_dir_all(&real_base).expect("mkdir real base");
    symlink(&real_base, &snaps_base).expect("symlink base");
    let isolator = ShadowCopyIsolator::new().with_snapshots_base_dir(&snaps_base);
    let actual_ws = fs::canonicalize(&ws).expect("canon ws");
    let expected_dir = isolator.snapshots_dir_for_workspace(&actual_ws);
    let canon_dir = fs::canonicalize(&real_base)
        .expect("canon")
        .join(expected_dir.strip_prefix(&snaps_base).expect("strip"));
    let missing_handle = SnapshotHandle {
        snapshot_id: "snap-missing".to_string(),
        backend_is_git: false,
        git_ref: None,
        commit_oid: None,
        tree_oid: None,
        shadow_path: Some(canon_dir.join("snap-missing")),
    };
    assert!(isolator
        .resolve_contained_snapshot_path_inner(&actual_ws, &missing_handle, true)
        .expect("missing expected parent allowed for delete")
        .is_none());
    assert!(isolator
        .resolve_contained_snapshot_path(&actual_ws, &missing_handle)
        .is_err());

    fs::create_dir_all(expected_dir.parent().expect("parent")).expect("mkdir parent");
    symlink(&real_snaps, &expected_dir).expect("symlink expected_dir");
    assert!(isolator
        .resolve_contained_snapshot_path_inner(&actual_ws, &missing_handle, true)
        .is_err());
}

#[tokio::test]
async fn capture_snapshot_cancellable_cleans_up_on_diff_error() {
    use crate::port::WorkspaceSnapshotPort;
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;

    let temp = TempDir::new().expect("tempdir");
    let primary = temp.path().join("primary");
    let cache = temp.path().join("cache");
    let snaps = temp.path().join("snaps");
    fs::create_dir_all(&primary).expect("mkdir primary");
    fs::create_dir_all(&cache).expect("mkdir cache");
    fs::write(primary.join("a.txt"), "hello\n").expect("write a.txt");

    let cache_str = cache.to_string_lossy().into_owned();
    let isolator = ShadowCopyIsolator::with_env_lookup(Arc::new(move |key| match key {
        "GREIN_CACHE_DIR" => Some(cache_str.clone()),
        _ => None,
    }))
    .with_snapshots_base_dir(&snaps);

    let shadow_path = isolator
        .open_thread_worktree(&primary, "t-cancel-cleanup", None)
        .expect("open shadow");
    let cancel = Arc::new(AtomicBool::new(true));
    let res = tokio::time::timeout(
        Duration::from_secs(5),
        isolator.capture_snapshot_cancellable(&shadow_path, "snap-cancelled", cancel),
    )
    .await
    .expect("capture_snapshot_cancellable timed out");
    assert!(res.is_err());

    let primary_canon = fs::canonicalize(&primary).expect("canon primary");
    let snaps_dir = isolator.snapshots_dir_for_workspace(&primary_canon);
    assert!(
        !snaps_dir.join("snap-cancelled").exists(),
        "cancelled snapshot directory must be cleaned up"
    );
}
