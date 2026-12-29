use std::fs;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tempfile::TempDir;

use super::{ShadowCopyOptions, ShadowSnapshot, SHADOW_STAGING_PREFIX};
use crate::diff::{compute_directory_diff_stats_with_excludes, count_dirty_files, has_dirty_files};

fn has_staging_dir(shadow_base: &Path) -> bool {
    fs::read_dir(shadow_base)
        .ok()
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .any(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(SHADOW_STAGING_PREFIX)
        })
}

#[test]
fn shadow_snapshot_skips_nested_git_repos_and_build_dirs_and_merge_back_preserves_them() {
    let temp = TempDir::new().expect("tempdir");
    let primary = temp.path().join("primary");
    let shadow_base = temp.path().join("shadow-base");
    let cache_base = temp.path().join("cache-base");
    fs::create_dir_all(&primary).expect("mkdir primary");
    fs::create_dir_all(&cache_base).expect("mkdir cache");

    fs::write(primary.join("keep.txt"), "v1\n").expect("write keep");
    for kept_dir in ["dist", "build", "vendor"] {
        let dir = primary.join(kept_dir);
        fs::create_dir_all(&dir).expect("mkdir kept");
        fs::write(dir.join("asset.txt"), "kept\n").expect("write kept file");
    }

    let skipped_dirs = [
        "node_modules",
        "target",
        ".venv",
        "venv",
        "__pycache__",
        ".direnv",
        ".gradle",
        ".next",
        ".nuxt",
        ".svelte-kit",
        ".parcel-cache",
        ".turbo",
        ".pytest_cache",
        ".mypy_cache",
        ".ruff_cache",
        ".tox",
        ".zig-cache",
        "zig-out",
    ];
    for name in skipped_dirs {
        let dir = primary.join(name);
        fs::create_dir_all(&dir).expect("mkdir skipped");
        fs::write(dir.join("gen.txt"), "generated\n").expect("write skipped file");
    }

    let nested_repo_dir = primary.join("nested-repo-dir");
    fs::create_dir_all(nested_repo_dir.join(".git")).expect("mkdir nested .git dir");
    fs::write(nested_repo_dir.join("code.rs"), "fn main() {}\n").expect("write nested repo file");

    let nested_repo_file = primary.join("nested-repo-file");
    fs::create_dir_all(&nested_repo_file).expect("mkdir nested repo file");
    fs::write(nested_repo_file.join(".git"), "gitdir: ../fake\n").expect("write .git file");
    fs::write(nested_repo_file.join("lib.rs"), "pub fn ok() {}\n").expect("write nested lib");

    let snap = ShadowSnapshot::create_in_base_with_options(
        &primary,
        &primary,
        &shadow_base,
        "snap-skip",
        &cache_base,
        &ShadowCopyOptions::default(),
    )
    .expect("create snapshot");

    assert!(snap.shadow_path().join("keep.txt").is_file());
    for kept_dir in ["dist", "build", "vendor"] {
        assert!(
            snap.shadow_path()
                .join(kept_dir)
                .join("asset.txt")
                .is_file(),
            "{kept_dir} must NOT be skipped"
        );
    }
    for name in skipped_dirs {
        assert!(
            !snap.shadow_path().join(name).exists(),
            "{name} must be skipped"
        );
    }
    assert!(!snap.shadow_path().join("nested-repo-dir").exists());
    assert!(!snap.shadow_path().join("nested-repo-file").exists());

    assert!(!has_dirty_files(&primary, snap.shadow_path(), &[]).expect("has_dirty_files"));
    assert_eq!(
        count_dirty_files(&primary, snap.shadow_path(), &[]).expect("count_dirty_files"),
        0
    );
    assert_eq!(
        compute_directory_diff_stats_with_excludes(&primary, snap.shadow_path(), &[])
            .expect("diff stats"),
        (0, 0, 0)
    );

    fs::write(snap.shadow_path().join("keep.txt"), "v2\n").expect("modify keep");
    fs::write(snap.shadow_path().join("added.txt"), "new\n").expect("add file");
    fs::remove_file(snap.shadow_path().join("dist/asset.txt")).expect("delete dist file");
    snap.merge_back().expect("merge back");

    assert_eq!(
        fs::read_to_string(primary.join("keep.txt")).expect("read keep"),
        "v2\n"
    );
    assert_eq!(
        fs::read_to_string(primary.join("added.txt")).expect("read added"),
        "new\n"
    );
    assert!(!primary.join("dist/asset.txt").exists());
    for name in skipped_dirs {
        assert!(
            primary.join(name).join("gen.txt").is_file(),
            "merge_back must preserve skipped dir {name}"
        );
    }
    assert!(primary.join("nested-repo-dir/code.rs").is_file());
    assert!(primary.join("nested-repo-file/lib.rs").is_file());
}

#[test]
fn shadow_snapshot_enforces_file_byte_and_deadline_caps_without_leaving_staging_or_partial_dir() {
    let temp = TempDir::new().expect("tempdir");
    let primary = temp.path().join("primary");
    let shadow_base = temp.path().join("shadow-base");
    let cache_base = temp.path().join("cache-base");
    fs::create_dir_all(&primary).expect("mkdir primary");
    fs::create_dir_all(&cache_base).expect("mkdir cache");

    fs::write(primary.join("a.bin"), vec![1u8; 1024]).expect("write a");
    fs::write(primary.join("b.bin"), vec![2u8; 1024]).expect("write b");
    fs::write(primary.join("c.bin"), vec![3u8; 1024]).expect("write c");

    let file_cap_err = ShadowSnapshot::create_in_base_with_options(
        &primary,
        &primary,
        &shadow_base,
        "snap-max-files",
        &cache_base,
        &ShadowCopyOptions {
            max_files: Some(2),
            ..ShadowCopyOptions::default()
        },
    );
    assert!(file_cap_err.is_err());
    assert!(!shadow_base.join("snap-max-files").exists());
    assert!(!has_staging_dir(&shadow_base));

    let byte_cap_err = ShadowSnapshot::create_in_base_with_options(
        &primary,
        &primary,
        &shadow_base,
        "snap-max-bytes",
        &cache_base,
        &ShadowCopyOptions {
            max_bytes: Some(2000),
            ..ShadowCopyOptions::default()
        },
    );
    assert!(byte_cap_err.is_err());
    assert!(!shadow_base.join("snap-max-bytes").exists());
    assert!(!has_staging_dir(&shadow_base));

    let deadline_err = ShadowSnapshot::create_in_base_with_options(
        &primary,
        &primary,
        &shadow_base,
        "snap-deadline",
        &cache_base,
        &ShadowCopyOptions {
            deadline: Some(Instant::now() - Duration::from_millis(1)),
            ..ShadowCopyOptions::default()
        },
    );
    assert!(deadline_err.is_err());
    assert!(!shadow_base.join("snap-deadline").exists());
    assert!(!has_staging_dir(&shadow_base));
}

#[test]
fn shadow_snapshot_aborts_promptly_when_cancel_flag_is_set() {
    let temp = TempDir::new().expect("tempdir");
    let primary = temp.path().join("primary");
    let shadow_base = temp.path().join("shadow-base");
    let cache_base = temp.path().join("cache-base");
    fs::create_dir_all(&primary).expect("mkdir primary");
    fs::create_dir_all(&cache_base).expect("mkdir cache");

    let chunk = vec![42u8; 256 * 1024];
    for idx in 0..8 {
        fs::write(primary.join(format!("file-{idx}.bin")), &chunk).expect("write file");
    }

    let pre_cancelled = Arc::new(AtomicBool::new(true));
    let err = match ShadowSnapshot::create_in_base_with_options(
        &primary,
        &primary,
        &shadow_base,
        "snap-pre-cancel",
        &cache_base,
        &ShadowCopyOptions {
            cancel: Some(pre_cancelled),
            ..ShadowCopyOptions::default()
        },
    ) {
        Ok(_) => panic!("expected cancellation error"),
        Err(err) => err,
    };
    assert_eq!(err.kind(), io::ErrorKind::Interrupted);
    assert!(!shadow_base.join("snap-pre-cancel").exists());
    assert!(!has_staging_dir(&shadow_base));

    let large_dir = temp.path().join("large");
    fs::create_dir_all(&large_dir).expect("mkdir large");
    let big = vec![7u8; 1024 * 1024];
    for idx in 0..64 {
        fs::write(large_dir.join(format!("big-{idx:02}.bin")), &big).expect("write big");
    }
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_thread_flag = Arc::clone(&cancel);
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(2));
        cancel_thread_flag.store(true, Ordering::SeqCst);
    });
    let started = Instant::now();
    let res = ShadowSnapshot::create_in_base_with_options(
        &large_dir,
        &large_dir,
        &shadow_base,
        "snap-mid-cancel",
        &cache_base,
        &ShadowCopyOptions {
            cancel: Some(Arc::clone(&cancel)),
            ..ShadowCopyOptions::default()
        },
    );
    canceller.join().expect("join canceller");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "cancel took too long: {:?}",
        started.elapsed()
    );
    if let Err(err) = res {
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
        assert!(!shadow_base.join("snap-mid-cancel").exists());
        assert!(!has_staging_dir(&shadow_base));
    }
}

#[test]
fn copy_helpers_refuse_to_wipe_skipped_or_nested_git_dirs() {
    let temp = TempDir::new().expect("tempdir");
    let src = temp.path().join("src");
    let dst = temp.path().join("dst");
    fs::create_dir_all(&src).expect("mkdir src");
    fs::create_dir_all(&dst).expect("mkdir dst");

    fs::write(src.join("node_modules"), "file-replacing-dir\n").expect("write src file");
    let dst_nm = dst.join("node_modules");
    fs::create_dir_all(&dst_nm).expect("mkdir dst node_modules");
    fs::write(dst_nm.join("keep.js"), "important\n").expect("write keep.js");

    let opts = super::ShadowCopyOptions::default();
    let mut budget = super::ShadowCopyBudget::new(&opts);
    let err = super::copy_file_cow(&src.join("node_modules"), &dst_nm, false, &mut budget)
        .expect_err("copy_file_cow must refuse removing skipped directory");
    assert!(
        dst_nm.join("keep.js").is_file(),
        "skipped dir must survive: {err}"
    );

    let nested_src = src.join("sub");
    let nested_dst = dst.join("sub");
    fs::create_dir_all(&nested_src).expect("mkdir nested src");
    fs::write(nested_src.join("a.txt"), "overwrite\n").expect("write a.txt");
    fs::create_dir_all(nested_dst.join(".git")).expect("mkdir nested .git");
    fs::write(nested_dst.join("a.txt"), "original\n").expect("write original");

    let mut budget2 = super::ShadowCopyBudget::new(&opts);
    let dir_err = super::copy_directory_recursive(&src, &dst, &[], false, &mut budget2)
        .expect_err("copy_directory_recursive must refuse overwriting nested git repo");
    assert_eq!(
        fs::read_to_string(nested_dst.join("a.txt")).expect("read nested a.txt"),
        "original\n",
        "nested repo file must remain untouched: {dir_err}"
    );
}

#[cfg(unix)]
#[test]
fn remove_deleted_entries_handles_enotdir_symlink_ancestor_and_non_file_leaf() {
    use std::os::unix::fs::symlink;

    let temp = TempDir::new().expect("tempdir");
    let primary = temp.path().join("primary");
    let shadow = temp.path().join("shadow");
    let outside = temp.path().join("outside");
    fs::create_dir_all(primary.join("as-file")).expect("mkdir as-file");
    fs::create_dir_all(primary.join("as-link")).expect("mkdir as-link");
    fs::create_dir_all(primary.join("leaf-link")).expect("mkdir leaf-link");
    fs::create_dir_all(primary.join("leaf-dir")).expect("mkdir leaf-dir");
    fs::create_dir_all(&shadow).expect("mkdir shadow");
    fs::create_dir_all(&outside).expect("mkdir outside");

    fs::write(primary.join("as-file/old.txt"), "bye\n").expect("write as-file/old.txt");
    fs::write(primary.join("as-link/old.txt"), "bye\n").expect("write as-link/old.txt");
    fs::write(primary.join("leaf-link/old.txt"), "bye\n").expect("write leaf-link/old.txt");
    fs::write(primary.join("leaf-dir/old.txt"), "bye\n").expect("write leaf-dir/old.txt");
    fs::write(outside.join("old.txt"), "outside\n").expect("write outside");

    fs::write(shadow.join("as-file"), "now-a-file\n").expect("write shadow as-file");
    symlink(&outside, shadow.join("as-link")).expect("symlink as-link");
    fs::create_dir_all(shadow.join("leaf-link")).expect("mkdir shadow leaf-link");
    symlink(outside.join("old.txt"), shadow.join("leaf-link/old.txt")).expect("symlink leaf");
    fs::create_dir_all(shadow.join("leaf-dir/old.txt")).expect("mkdir shadow leaf-dir/old.txt");

    let removed = super::remove_deleted_entries(&primary, &shadow, &primary, &[])
        .expect("remove_deleted_entries must not fail on ENOTDIR or symlinks");
    assert!(removed);
    assert!(!primary.join("as-file/old.txt").exists());
    assert!(!primary.join("as-link/old.txt").exists());
    assert!(!primary.join("leaf-link/old.txt").exists());
    assert!(!primary.join("leaf-dir/old.txt").exists());
    assert!(outside.join("old.txt").is_file());
}
