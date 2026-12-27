use std::fs;
use std::sync::Arc;

use tempfile::TempDir;

use super::ShadowCopyIsolator;
use crate::port::{SnapshotHandle, WorkspaceSnapshotPort};
use crate::shadow::SHADOW_META_FILE;

#[tokio::test]
async fn spoofed_metadata_outside_snapshots_dir_is_rejected_by_all_methods() {
    let temp = TempDir::new().expect("tempdir");
    let ws = temp.path().join("ws");
    let cache = temp.path().join("cache");
    let outside_parent = temp.path().join("outside-parent");
    let outside_snap = outside_parent.join("spoofed-snap");

    fs::create_dir_all(&ws).expect("mkdir ws");
    fs::create_dir_all(&outside_snap).expect("mkdir outside snap");
    fs::write(ws.join("doc.txt"), "original\n").expect("write doc");
    fs::write(outside_snap.join("secret.txt"), "host-secret\n").expect("write secret");
    let ws_canon = fs::canonicalize(&ws).expect("canon ws");

    let meta_json = serde_json::json!({ "primary_root": ws_canon }).to_string();
    fs::write(outside_parent.join(SHADOW_META_FILE), meta_json).expect("write spoofed meta");

    let cache_str = cache.to_string_lossy().into_owned();
    let isolator = ShadowCopyIsolator::with_env_lookup(Arc::new(move |key| match key {
        "GREIN_CACHE_DIR" => Some(cache_str.clone()),
        _ => None,
    }));

    let valid = isolator
        .capture_snapshot(&ws_canon, "valid-snap")
        .await
        .expect("capture valid snapshot");

    let spoofed = SnapshotHandle {
        snapshot_id: "spoofed-snap".to_string(),
        backend_is_git: false,
        git_ref: None,
        commit_oid: None,
        tree_oid: None,
        shadow_path: Some(outside_snap.clone()),
    };

    assert!(isolator
        .restore_snapshot_in_place(&ws_canon, &spoofed)
        .await
        .is_err());
    assert_eq!(
        fs::read_to_string(ws_canon.join("doc.txt")).unwrap(),
        "original\n"
    );
    assert!(!ws_canon.join("secret.txt").exists());

    assert!(isolator
        .fork_worktree_from_snapshot(&ws_canon, &spoofed, "forked-bad", "ignored")
        .await
        .is_err());

    assert!(isolator
        .diff_snapshots(&ws_canon, &spoofed, None, 50)
        .await
        .is_err());
    assert!(isolator
        .diff_snapshots(&ws_canon, &valid.handle, Some(&spoofed), 50)
        .await
        .is_err());

    assert!(isolator.delete_snapshot(&ws_canon, &spoofed).await.is_err());
    assert!(outside_snap.join("secret.txt").is_file());
}

#[cfg(unix)]
#[tokio::test]
async fn symlink_inside_snapshots_dir_is_rejected_and_delete_unlinks_only_symlink() {
    use std::os::unix::fs::symlink;

    let temp = TempDir::new().expect("tempdir");
    let ws = temp.path().join("ws");
    let shadow_base = temp.path().join("cache/shadow");
    let target_dir = temp.path().join("external-target");

    fs::create_dir_all(&ws).expect("mkdir ws");
    fs::create_dir_all(&target_dir).expect("mkdir target");
    fs::write(ws.join("doc.txt"), "original\n").expect("write doc");
    fs::write(target_dir.join("keep.txt"), "do-not-touch\n").expect("write keep");
    let ws_canon = fs::canonicalize(&ws).expect("canon ws");

    let isolator = ShadowCopyIsolator::with_shadow_base(&shadow_base);
    let valid = isolator
        .capture_snapshot(&ws_canon, "seed-snap")
        .await
        .expect("capture seed snapshot");
    let snap_parent = valid
        .handle
        .shadow_path
        .as_deref()
        .and_then(|p| p.parent())
        .expect("snap parent");

    let link_path = snap_parent.join("link-snap");
    symlink(&target_dir, &link_path).expect("create symlink");
    let link_handle = SnapshotHandle {
        snapshot_id: "link-snap".to_string(),
        backend_is_git: false,
        git_ref: None,
        commit_oid: None,
        tree_oid: None,
        shadow_path: Some(link_path.clone()),
    };

    assert!(isolator
        .restore_snapshot_in_place(&ws_canon, &link_handle)
        .await
        .is_err());
    assert!(isolator
        .fork_worktree_from_snapshot(&ws_canon, &link_handle, "fork-sym", "ignored")
        .await
        .is_err());
    assert!(isolator
        .diff_snapshots(&ws_canon, &link_handle, None, 50)
        .await
        .is_err());

    isolator
        .delete_snapshot(&ws_canon, &link_handle)
        .await
        .expect("delete symlink snapshot");
    assert!(fs::symlink_metadata(&link_path).is_err());
    assert!(target_dir.join("keep.txt").is_file());
}
