use super::*;
use std::fs;
use std::process::Command;
use tempfile::TempDir;

fn init_repo(dir: &Path) {
    fs::create_dir_all(dir).expect("mkdir repo");
    for args in [
        &["init"][..],
        &["config", "user.name", "Test"][..],
        &["config", "user.email", "test@example.com"][..],
    ] {
        let status = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .status()
            .expect("git");
        assert!(status.success(), "git {args:?} failed");
    }
    fs::write(dir.join("README.md"), "hello\n").expect("write");
    for args in [&["add", "."][..], &["commit", "-m", "init"][..]] {
        let status = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .status()
            .expect("git");
        assert!(status.success(), "git {args:?} failed");
    }
}

fn ref_exists(repo: &Path, git_ref: &str) -> bool {
    run_git_capture(
        repo,
        &[
            OsStr::new("show-ref"),
            OsStr::new("--verify"),
            OsStr::new("--quiet"),
            OsStr::new(git_ref),
        ],
        &[],
        true,
    )
    .expect("show-ref")
    .status
    .success()
}

#[test]
fn delete_git_snapshots_batch_deletes_multiple_refs_in_one_batch() {
    let temp = TempDir::new().expect("tempdir");
    let repo = temp.path().join("repo");
    init_repo(&repo);

    let s1 = capture_git_snapshot(&repo, "snap-batch-1").expect("s1");
    let s2 = capture_git_snapshot(&repo, "snap-batch-2").expect("s2");
    let keep = capture_git_snapshot(&repo, "snap-batch-keep").expect("keep");

    let r1 = s1.handle.git_ref.clone().expect("r1");
    let r2 = s2.handle.git_ref.clone().expect("r2");
    let rk = keep.handle.git_ref.clone().expect("rk");
    assert!(ref_exists(&repo, &r1));
    assert!(ref_exists(&repo, &r2));
    assert!(ref_exists(&repo, &rk));

    let missing = SnapshotHandle {
        snapshot_id: "missing".to_string(),
        backend_is_git: true,
        git_ref: Some("refs/grein/snapshots/does-not-exist".to_string()),
        commit_oid: None,
        tree_oid: None,
        shadow_path: None,
    };
    delete_git_snapshots_batch(&repo, &[s1.handle.clone(), s1.handle, s2.handle, missing])
        .expect("batch delete with duplicate and missing refs");

    assert!(!ref_exists(&repo, &r1));
    assert!(!ref_exists(&repo, &r2));
    assert!(ref_exists(&repo, &rk));

    delete_git_snapshots_batch(&repo, &[]).expect("empty batch");

    let bad_ref = SnapshotHandle {
        snapshot_id: "bad".to_string(),
        backend_is_git: true,
        git_ref: Some("refs/heads/main".to_string()),
        commit_oid: None,
        tree_oid: None,
        shadow_path: None,
    };
    assert!(delete_git_snapshots_batch(&repo, &[bad_ref, keep.handle.clone()]).is_err());
    assert!(
        ref_exists(&repo, &rk),
        "rejected batch must not delete valid refs"
    );

    let shadow_handle = SnapshotHandle {
        snapshot_id: "shadow".to_string(),
        backend_is_git: false,
        git_ref: None,
        commit_oid: None,
        tree_oid: None,
        shadow_path: None,
    };
    assert!(delete_git_snapshots_batch(&repo, &[shadow_handle]).is_err());
}

#[test]
fn validate_snapshot_ref_enforces_snapshot_id_rules() {
    assert!(validate_snapshot_ref("refs/grein/snapshots/snap_1-ok").is_ok());
    let too_long = format!("refs/grein/snapshots/{}", "a".repeat(129));
    for bad in [
        "refs/heads/main",
        "refs/grein/snapshots/",
        "refs/grein/snapshots/-bad",
        "refs/grein/snapshots/a/b",
        "refs/grein/snapshots/a.b",
        "refs/grein/snapshots/a..b",
        "refs/grein/snapshots/a b",
        too_long.as_str(),
    ] {
        assert!(
            validate_snapshot_ref(bad).is_err(),
            "expected validate_snapshot_ref rejection for {bad:?}"
        );
    }
}

fn run_git_ok(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .status()
        .expect("git");
    assert!(status.success(), "git {args:?} in {dir:?} failed");
}

#[test]
fn restore_git_snapshot_preserves_gitlink_submodule_directories() {
    let temp = TempDir::new().expect("tempdir");
    let repo = temp.path().join("repo");
    init_repo(&repo);

    let sub = repo.join("sub");
    init_repo(&sub);
    fs::write(sub.join("sub_v1.txt"), "nested-v1\n").expect("write sub v1");
    run_git_ok(&sub, &["add", "."]);
    run_git_ok(&sub, &["commit", "-m", "sub v1"]);
    run_git_ok(&repo, &["add", "sub"]);
    run_git_ok(&repo, &["commit", "-m", "add gitlink v1"]);

    let snap_v1 = capture_git_snapshot(&repo, "snap-gitlink-1").expect("snap v1");

    fs::write(sub.join("sub_v2.txt"), "nested-v2\n").expect("write sub v2");
    run_git_ok(&sub, &["add", "."]);
    run_git_ok(&sub, &["commit", "-m", "sub v2"]);
    fs::write(repo.join("README.md"), "updated\n").expect("update readme");

    restore_git_snapshot_in_place(&repo, &snap_v1.handle).expect("restore v1");

    assert_eq!(
        fs::read_to_string(repo.join("README.md")).expect("read readme"),
        "hello\n"
    );
    assert!(
        sub.join(".git").exists(),
        "nested gitlink .git must never be wiped on restore"
    );
    assert_eq!(
        fs::read_to_string(sub.join("sub_v2.txt")).expect("read sub v2"),
        "nested-v2\n"
    );
}

#[test]
fn parse_diff_raw_z_skips_gitlink_entries_across_statuses() {
    let raw = b":160000 160000 aaa bbb M\0sub-mod\0\
:000000 160000 000 bbb A\0sub-add\0\
:160000 000000 aaa 000 D\0sub-del\0\
:160000 100644 aaa bbb T\0sub-type\0\
:100644 100644 aaa bbb M\0keep.txt\0\
:100644 000000 aaa 000 D\0drop.txt\0";
    let (delete_paths, restore_paths) =
        snapshot_git_helpers::parse_diff_raw_z(raw).expect("parse raw diff");
    assert_eq!(delete_paths, vec![PathBuf::from("drop.txt")]);
    assert_eq!(restore_paths, vec![PathBuf::from("keep.txt")]);
}
