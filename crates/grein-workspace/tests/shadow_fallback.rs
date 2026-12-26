use grein_workspace::diff::{compute_directory_diff, compute_directory_diff_with_excludes};
use grein_workspace::shadow::{detect_git_environment, ShadowSnapshot, SHADOW_META_FILE};
use std::fs;
use std::sync::{Mutex, MutexGuard};
use tempfile::tempdir;

static ENV_MUTEX: Mutex<()> = Mutex::new(());

struct EnvVarGuard {
    key: &'static str,
    prev: Option<std::ffi::OsString>,
    _lock: MutexGuard<'static, ()>,
}

impl EnvVarGuard {
    fn set(key: &'static str, val: &std::path::Path) -> Self {
        let lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var_os(key);
        std::env::set_var(key, val);
        Self {
            key,
            prev,
            _lock: lock,
        }
    }
}

impl Drop for EnvVarGuard {
    fn drop(&mut self) {
        match self.prev.take() {
            Some(v) => std::env::set_var(self.key, v),
            None => std::env::remove_var(self.key),
        }
    }
}

#[test]
fn test_fallback_detection_in_non_git_directory() {
    let temp = tempdir().expect("failed to create temp dir");
    let non_git_path = temp.path();

    let is_git = detect_git_environment(non_git_path);
    assert!(
        !is_git,
        "non-git temporary directory must trigger fallback mode"
    );
}

#[test]
fn test_shadow_snapshot_lifecycle_and_creation() {
    let temp = tempdir().expect("failed to create temp dir");
    let primary_dir = temp.path().join("primary");
    fs::create_dir_all(&primary_dir).expect("failed to create primary dir");

    let file_a = primary_dir.join("file_a.txt");
    fs::write(&file_a, "initial content\n").expect("failed to write file_a");

    let shadow_base = temp.path().join("shadow_base");
    let thread_id = "thread-12345";
    let shadow = ShadowSnapshot::create_in_base(&primary_dir, &shadow_base, thread_id)
        .expect("failed to create shadow snapshot");

    let expected_shadow_path = shadow_base.join(thread_id);
    assert_eq!(shadow.shadow_path(), expected_shadow_path.as_path());
    assert!(shadow.shadow_path().exists(), "shadow path must exist");
    assert!(
        shadow_base.join(SHADOW_META_FILE).is_file(),
        "shadow metadata file must exist"
    );
    assert!(
        !primary_dir.join(".grein").exists(),
        "primary dir must not contain .grein"
    );

    let shadow_file_a = shadow.shadow_path().join("file_a.txt");
    assert!(shadow_file_a.exists(), "shadow file_a must exist");
    assert_eq!(
        fs::read_to_string(&shadow_file_a).expect("failed to read shadow file_a"),
        "initial content\n"
    );

    shadow.cleanup().expect("failed to cleanup shadow snapshot");
    assert!(
        !shadow.shadow_path().exists(),
        "shadow path should be removed after cleanup"
    );
}

#[test]
fn test_diff_generation_against_primary() {
    let temp = tempdir().expect("failed to create temp dir");
    let primary_dir = temp.path().join("primary");
    fs::create_dir_all(&primary_dir).expect("failed to create primary dir");

    let file_a = primary_dir.join("hello.rs");
    fs::write(&file_a, "fn main() {\n    println!(\"hello\");\n}\n").expect("failed to write file");

    let shadow_base = temp.path().join("shadow_base");
    let thread_id = "thread-diff-test";
    let shadow = ShadowSnapshot::create_in_base(&primary_dir, &shadow_base, thread_id)
        .expect("failed to create shadow snapshot");

    let shadow_file_a = shadow.shadow_path().join("hello.rs");
    fs::write(
        &shadow_file_a,
        "fn main() {\n    println!(\"hello, world!\");\n}\n",
    )
    .expect("failed to modify shadow file");

    let diff =
        compute_directory_diff(&primary_dir, shadow.shadow_path()).expect("failed to compute diff");

    assert!(
        !diff.is_empty(),
        "diff must not be empty for modified files"
    );
    assert!(
        diff.contains("-    println!(\"hello\");"),
        "diff must show removed line"
    );
    assert!(
        diff.contains("+    println!(\"hello, world!\");"),
        "diff must show added line"
    );

    shadow.cleanup().expect("failed to cleanup shadow snapshot");
}

#[test]
fn test_merge_back_to_primary() {
    let temp = tempdir().expect("failed to create temp dir");
    let primary_dir = temp.path().join("primary");
    fs::create_dir_all(&primary_dir).expect("failed to create primary dir");

    let file_to_update = primary_dir.join("config.toml");
    fs::write(&file_to_update, "version = 1\n").expect("failed to write config");

    let shadow_base = temp.path().join("shadow_base");
    let thread_id = "thread-merge-test";
    let shadow = ShadowSnapshot::create_in_base(&primary_dir, &shadow_base, thread_id)
        .expect("failed to create shadow snapshot");

    let shadow_file_update = shadow.shadow_path().join("config.toml");
    fs::write(&shadow_file_update, "version = 2\nenabled = true\n")
        .expect("failed to update shadow config");

    let shadow_new_file = shadow.shadow_path().join("new_file.txt");
    fs::write(&shadow_new_file, "created in shadow\n").expect("failed to write new file");

    shadow
        .merge_back()
        .expect("failed to merge back to primary");

    assert_eq!(
        fs::read_to_string(&file_to_update).expect("failed to read updated primary config"),
        "version = 2\nenabled = true\n"
    );

    let merged_new_file = primary_dir.join("new_file.txt");
    assert!(
        merged_new_file.exists(),
        "new file must be merged into primary"
    );
    assert_eq!(
        fs::read_to_string(&merged_new_file).expect("failed to read new file"),
        "created in shadow\n"
    );

    shadow.cleanup().expect("failed to cleanup shadow snapshot");
}

#[test]
fn test_merge_back_removes_deleted_files_and_preserves_metadata_and_git() {
    let temp = tempdir().expect("failed to create temp dir");
    let primary_dir = temp.path().join("primary");
    let shadow_base = temp.path().join("shadow_base");
    fs::create_dir_all(primary_dir.join("nested/deep")).expect("failed to create nested dirs");
    fs::create_dir_all(primary_dir.join(".git")).expect("failed to create .git dir");
    fs::write(primary_dir.join(".git/HEAD"), "ref: refs/heads/main\n").expect("write .git/HEAD");

    let keep_file = primary_dir.join("keep.txt");
    let doomed_file = primary_dir.join("doomed.txt");
    let nested_file = primary_dir.join("nested/deep/gone.txt");
    fs::write(&keep_file, "keep\n").expect("failed to write keep");
    fs::write(&doomed_file, "doomed\n").expect("failed to write doomed");
    fs::write(&nested_file, "nested\n").expect("failed to write nested");

    let shadow = ShadowSnapshot::create_in_base(&primary_dir, &shadow_base, "thread-delete-test")
        .expect("failed to create shadow snapshot");

    assert!(
        !shadow.shadow_path().join(".git").exists(),
        ".git must not be copied to shadow"
    );

    fs::remove_file(shadow.shadow_path().join("doomed.txt")).expect("failed to delete shadow file");
    fs::remove_file(shadow.shadow_path().join("nested/deep/gone.txt"))
        .expect("failed to delete nested shadow file");

    shadow
        .merge_back()
        .expect("failed to merge back to primary");

    assert!(!doomed_file.exists(), "deleted file must be removed");
    assert!(!nested_file.exists(), "nested deleted file must be removed");
    assert!(
        !primary_dir.join("nested").exists(),
        "empty directories must be pruned"
    );
    assert!(keep_file.exists(), "untouched file must remain");
    assert!(
        primary_dir.join(".git/HEAD").exists(),
        ".git must be preserved"
    );
    assert!(
        shadow_base.join(SHADOW_META_FILE).is_file(),
        "shadow metadata file must be preserved"
    );
    assert!(
        !primary_dir.join(".grein").exists(),
        "primary dir must not contain .grein"
    );

    shadow.cleanup().expect("failed to cleanup shadow snapshot");
}

#[test]
fn test_shadow_edit_does_not_mutate_primary_before_merge_back() {
    let temp = tempdir().expect("failed to create temp dir");
    let primary_dir = temp.path().join("primary");
    fs::create_dir_all(&primary_dir).expect("failed to create primary dir");

    let primary_file = primary_dir.join("data.txt");
    fs::write(&primary_file, "original\n").expect("failed to write primary file");

    let shadow_base = temp.path().join("shadow_base");
    let shadow =
        ShadowSnapshot::create_in_base(&primary_dir, &shadow_base, "thread-isolation-test")
            .expect("failed to create shadow snapshot");

    fs::write(shadow.shadow_path().join("data.txt"), "edited\n")
        .expect("failed to edit shadow file");

    assert_eq!(
        fs::read_to_string(&primary_file).expect("failed to read primary file"),
        "original\n",
        "primary must not change before merge_back"
    );

    shadow.cleanup().expect("failed to cleanup shadow snapshot");
}

#[test]
fn test_compute_directory_diff_handles_binary_files() {
    let temp = tempdir().expect("failed to create temp dir");
    let primary_dir = temp.path().join("primary");
    fs::create_dir_all(&primary_dir).expect("failed to create primary dir");

    fs::write(primary_dir.join("blob.bin"), [0xff_u8, 0xfe, 0x00, 0x01])
        .expect("failed to write primary binary");
    fs::write(primary_dir.join("same.bin"), [0xc3_u8, 0x28, 0x00])
        .expect("failed to write primary same binary");

    let shadow_base = temp.path().join("shadow_base");
    let shadow = ShadowSnapshot::create_in_base(&primary_dir, &shadow_base, "thread-binary-test")
        .expect("failed to create shadow snapshot");

    fs::write(
        shadow.shadow_path().join("blob.bin"),
        [0xff_u8, 0xfe, 0x02, 0x03],
    )
    .expect("failed to modify shadow binary");

    let diff = compute_directory_diff(&primary_dir, shadow.shadow_path())
        .expect("binary files must not cause diff errors");

    assert!(
        diff.contains("Binary files a/blob.bin and b/blob.bin differ\n"),
        "diff must report differing binary file"
    );
    assert!(
        !diff.contains("same.bin"),
        "identical binary files must be skipped"
    );

    shadow.cleanup().expect("failed to cleanup shadow snapshot");
}

#[test]
fn test_shadow_create_in_base_nested_inside_primary_terminates_without_recursion() {
    let temp = tempdir().expect("failed to create temp dir");
    let primary_dir = temp.path().join("home-sim");
    fs::create_dir_all(primary_dir.join("docs")).expect("create primary");
    fs::write(primary_dir.join("root.txt"), "root\n").expect("write root");
    fs::write(primary_dir.join("docs/guide.md"), "guide\n").expect("write guide");

    let shadow_base = primary_dir.join(".cache/grein/shadow/home-sim-key");
    let shadow = ShadowSnapshot::create_in_base(&primary_dir, &shadow_base, "thread-home")
        .expect("nested shadow creation must terminate without infinite recursion");

    assert_eq!(
        fs::read_to_string(shadow.shadow_path().join("root.txt")).expect("read root"),
        "root\n"
    );
    assert_eq!(
        fs::read_to_string(shadow.shadow_path().join("docs/guide.md")).expect("read guide"),
        "guide\n"
    );
    assert!(
        !shadow
            .shadow_path()
            .join(".cache/grein/shadow/home-sim-key")
            .exists(),
        "shadow must not recurse into shadow_base"
    );

    let meta_raw =
        fs::read_to_string(shadow_base.join(SHADOW_META_FILE)).expect("read shadow metadata");
    let meta_json: serde_json::Value =
        serde_json::from_str(&meta_raw).expect("parse shadow metadata json");
    let expected_primary = fs::canonicalize(&primary_dir).expect("canon primary");
    assert_eq!(
        meta_json.get("primary_root").and_then(|v| v.as_str()),
        Some(expected_primary.to_string_lossy().as_ref())
    );

    fs::write(shadow.shadow_path().join("root.txt"), "edited\n").expect("edit shadow");
    shadow.merge_back().expect("merge back");
    assert_eq!(
        fs::read_to_string(primary_dir.join("root.txt")).expect("read primary"),
        "edited\n"
    );
    assert!(
        shadow_base.join(SHADOW_META_FILE).is_file(),
        "merge_back must preserve shadow_base metadata"
    );

    shadow.cleanup().expect("cleanup shadow");
}

#[test]
fn test_shadow_create_via_xdg_cache_inside_primary_skips_cache_base_dir() {
    let temp = tempdir().expect("failed to create temp dir");
    let primary_dir = temp.path().join("home-xdg");
    fs::create_dir_all(primary_dir.join("notes")).expect("create primary");
    fs::write(primary_dir.join("notes/todo.txt"), "todo\n").expect("write todo");

    let xdg_cache = primary_dir.join(".cache/grein");
    let _env_guard = EnvVarGuard::set("GREIN_CACHE_DIR", &xdg_cache);

    let shadow = ShadowSnapshot::create(&primary_dir, "thread-xdg-home")
        .expect("create via XDG cache dir inside primary");

    let primary_canon = fs::canonicalize(&primary_dir).expect("canon primary");
    let expected_shadow_base = grein_core::paths::shadow_dir_for_workspace(&primary_canon);
    assert_eq!(shadow.shadow_path(), expected_shadow_base.join("thread-xdg-home").as_path());
    assert!(
        !shadow.shadow_path().join(".cache/grein").exists(),
        "cache_base_dir must be excluded from shadow copy"
    );
    assert_eq!(
        fs::read_to_string(shadow.shadow_path().join("notes/todo.txt")).expect("read shadow todo"),
        "todo\n"
    );

    shadow.merge_back().expect("merge_back preserves xdg cache");
    assert!(expected_shadow_base.join(SHADOW_META_FILE).is_file());
    shadow.cleanup().expect("cleanup shadow");
}

#[test]
fn test_compute_directory_diff_with_excludes_skips_nested_shadow_and_cache_dirs() {
    let temp = tempdir().expect("failed to create temp dir");
    let primary_dir = temp.path().join("home-diff");
    fs::create_dir_all(primary_dir.join("notes")).expect("create notes");
    fs::write(primary_dir.join("notes/todo.txt"), "todo\n").expect("write todo");

    let xdg_cache = primary_dir.join(".cache/grein");
    fs::create_dir_all(xdg_cache.join("logs")).expect("create cache logs");
    fs::write(xdg_cache.join("logs/app.log"), "log\n").expect("write log");
    let _env_guard = EnvVarGuard::set("GREIN_CACHE_DIR", &xdg_cache);

    let shadow = ShadowSnapshot::create(&primary_dir, "thread-diff-excludes")
        .expect("create nested shadow");
    let shadow_base = shadow.shadow_path().parent().expect("shadow base");
    let excludes = vec![
        shadow.shadow_path().to_path_buf(),
        shadow_base.to_path_buf(),
        xdg_cache.clone(),
    ];

    let (clean_diff, clean_truncated) =
        compute_directory_diff_with_excludes(&primary_dir, shadow.shadow_path(), &excludes)
            .expect("compute diff with excludes");
    assert!(!clean_truncated);
    assert!(
        clean_diff.trim().is_empty(),
        "expected empty diff when only nested shadow/cache dirs exist, got:\n{clean_diff}"
    );

    fs::write(shadow.shadow_path().join("notes/todo.txt"), "done\n")
        .expect("edit shadow file");
    let (dirty_diff, dirty_truncated) =
        compute_directory_diff_with_excludes(&primary_dir, shadow.shadow_path(), &excludes)
            .expect("compute dirty diff with excludes");
    assert!(!dirty_truncated);
    assert!(dirty_diff.contains("-todo") && dirty_diff.contains("+done"));
    assert!(
        !dirty_diff.contains("app.log") && !dirty_diff.contains(".cache/grein"),
        "excluded cache paths must not appear in diff:\n{dirty_diff}"
    );

    shadow.cleanup().expect("cleanup shadow");
}

#[test]
fn test_merge_back_replaces_directory_with_file_and_file_with_directory() {
    let temp = tempdir().expect("failed to create temp dir");

    // Case (a): existing directory primary/item/nested.txt replaced by regular file shadow/item
    let primary_a = temp.path().join("primary_a");
    fs::create_dir_all(primary_a.join("item")).expect("create primary_a/item");
    fs::write(primary_a.join("item/nested.txt"), "nested\n").expect("write nested.txt");
    let shadow_base_a = temp.path().join("shadow_base_a");
    let shadow_a = ShadowSnapshot::create_in_base(&primary_a, &shadow_base_a, "thread-dir-to-file")
        .expect("create shadow_a");

    fs::remove_dir_all(shadow_a.shadow_path().join("item")).expect("remove shadow_a/item dir");
    fs::write(shadow_a.shadow_path().join("item"), "now a file\n")
        .expect("write shadow_a/item file");

    shadow_a
        .merge_back()
        .expect("merge_back should replace directory with file");
    assert!(
        primary_a.join("item").is_file(),
        "primary_a/item should now be a regular file"
    );
    assert_eq!(
        fs::read_to_string(primary_a.join("item")).expect("read replaced file"),
        "now a file\n"
    );
    shadow_a.cleanup().expect("cleanup shadow_a");

    // Case (b): existing regular file primary/item replaced by directory shadow/item/sub.txt
    let primary_b = temp.path().join("primary_b");
    fs::create_dir_all(&primary_b).expect("create primary_b");
    fs::write(primary_b.join("item"), "was a file\n").expect("write primary_b/item");
    let shadow_base_b = temp.path().join("shadow_base_b");
    let shadow_b = ShadowSnapshot::create_in_base(&primary_b, &shadow_base_b, "thread-file-to-dir")
        .expect("create shadow_b");

    fs::remove_file(shadow_b.shadow_path().join("item")).expect("remove shadow_b/item file");
    fs::create_dir_all(shadow_b.shadow_path().join("item")).expect("create shadow_b/item dir");
    fs::write(shadow_b.shadow_path().join("item/sub.txt"), "inside dir\n")
        .expect("write shadow_b/item/sub.txt");

    shadow_b
        .merge_back()
        .expect("merge_back should replace file with directory");
    assert!(
        primary_b.join("item").is_dir(),
        "primary_b/item should now be a directory"
    );
    assert_eq!(
        fs::read_to_string(primary_b.join("item/sub.txt")).expect("read sub.txt"),
        "inside dir\n"
    );
    shadow_b.cleanup().expect("cleanup shadow_b");
}

#[test]
fn test_shadow_create_in_base_rejects_path_traversal_thread_ids_without_deleting_dirs() {
    let temp = tempdir().expect("failed to create temp dir");
    let primary_dir = temp.path().join("primary");
    fs::create_dir_all(&primary_dir).expect("create primary");
    fs::write(primary_dir.join("file.txt"), "hello\n").expect("write primary file");

    let shadow_base = temp.path().join("shadow_base");
    let sibling_dir = shadow_base.join("sibling");
    fs::create_dir_all(&sibling_dir).expect("create sibling dir");
    fs::write(sibling_dir.join("keep.txt"), "sibling\n").expect("write sibling file");

    let escape_dir = temp.path().join("escape");
    fs::create_dir_all(&escape_dir).expect("create escape dir");
    fs::write(escape_dir.join("keep.txt"), "outside\n").expect("write escape file");

    for bad_id in ["", ".", "..", "a/b", "../escape", r"a\b", "bad\0id"] {
        let err = match ShadowSnapshot::create_in_base(&primary_dir, &shadow_base, bad_id) {
            Ok(_) => panic!("expected InvalidInput error for thread_id {bad_id:?}"),
            Err(err) => err,
        };
        assert_eq!(
            err.kind(),
            std::io::ErrorKind::InvalidInput,
            "expected InvalidInput for thread_id {bad_id:?}, got {err:?}"
        );
        assert!(
            shadow_base.is_dir(),
            "shadow_base must not be deleted for {bad_id:?}"
        );
        assert_eq!(
            fs::read_to_string(sibling_dir.join("keep.txt")).expect("sibling keep.txt intact"),
            "sibling\n"
        );
        assert_eq!(
            fs::read_to_string(escape_dir.join("keep.txt")).expect("escape keep.txt intact"),
            "outside\n"
        );
    }

    let create_err = match ShadowSnapshot::create(&primary_dir, "../escape") {
        Ok(_) => panic!("expected InvalidInput error from ShadowSnapshot::create"),
        Err(err) => err,
    };
    assert_eq!(create_err.kind(), std::io::ErrorKind::InvalidInput);
}

#[cfg(unix)]
#[test]
fn test_diff_and_count_dirty_files_skip_symlinks_and_bound_oversized_files() {
    use grein_workspace::diff::count_dirty_files;
    use std::os::unix::fs::symlink;

    let temp = tempdir().expect("tempdir");
    let primary = temp.path().join("primary");
    let shadow = temp.path().join("shadow");
    let outside = temp.path().join("outside_secret.txt");
    fs::create_dir_all(&primary).expect("mkdir primary");
    fs::create_dir_all(&shadow).expect("mkdir shadow");
    fs::write(&outside, "SECRET_HOST_DATA\n").expect("write outside");

    // Symlink loop & external file symlink must be ignored without infinite recursion or secret reads
    symlink(&primary, primary.join("loop_dir")).expect("symlink loop");
    symlink(&outside, shadow.join("leak.txt")).expect("symlink outside");
    fs::write(primary.join("same.txt"), "hello\n").expect("write same primary");
    fs::write(shadow.join("same.txt"), "hello\n").expect("write same shadow");
    fs::write(primary.join("changed.txt"), "old\n").expect("write changed primary");
    fs::write(shadow.join("changed.txt"), "new\n").expect("write changed shadow");

    let diff = compute_directory_diff(&primary, &shadow).expect("diff skips symlinks");
    assert!(!diff.contains("SECRET_HOST_DATA"));
    assert!(!diff.contains("leak.txt"));
    assert!(diff.contains("-old\n+new\n"));

    let dirty = count_dirty_files(&primary, &shadow, &[]).expect("count_dirty_files");
    assert_eq!(dirty, 1);

    // >2,000-line file computes unified diff cleanly without the legacy LCS cell cap
    let many_old = "a\n".repeat(2100);
    let many_new = "b\n".repeat(2100);
    fs::write(primary.join("many_lines.txt"), &many_old).expect("write many_lines primary");
    fs::write(shadow.join("many_lines.txt"), &many_new).expect("write many_lines shadow");
    let many_diff = compute_directory_diff(&primary, &shadow).expect("many_lines diff succeeds");
    assert!(many_diff.contains("--- a/many_lines.txt"));
    assert!(many_diff.contains("-a\n") && many_diff.contains("+b\n"));

    // Files exceeding MAX_DIFF_FILE_BYTES (2 MiB) still return a bounded summary
    let oversized_old = "a".repeat(2 * 1024 * 1024 + 16);
    let oversized_new = "b".repeat(2 * 1024 * 1024 + 16);
    fs::write(primary.join("huge.txt"), &oversized_old).expect("write huge primary");
    fs::write(shadow.join("huge.txt"), &oversized_new).expect("write huge shadow");
    let huge_diff = compute_directory_diff(&primary, &shadow).expect("huge diff bounded");
    assert!(huge_diff.contains("--- a/huge.txt\n+++ b/huge.txt\n@@ -0,0 +0,0 @@\n... (diff omitted:"));
    assert_eq!(
        count_dirty_files(&primary, &shadow, &[]).expect("count huge dirty"),
        3
    );
}

#[cfg(unix)]
#[test]
fn test_shadow_create_replaces_dangling_symlink_and_writes_meta_atomically() {
    use std::os::unix::fs::symlink;

    let temp = tempdir().expect("tempdir");
    let primary = temp.path().join("primary");
    let shadow_base = temp.path().join("shadow_base");
    fs::create_dir_all(&primary).expect("mkdir primary");
    fs::create_dir_all(&shadow_base).expect("mkdir shadow_base");
    fs::write(primary.join("hello.txt"), "world\n").expect("write hello");

    let dangling = shadow_base.join("dangling-tid");
    symlink(temp.path().join("nonexistent-target"), &dangling).expect("create dangling symlink");
    assert!(fs::symlink_metadata(&dangling).is_ok());

    let snap = ShadowSnapshot::create_in_base(&primary, &shadow_base, "dangling-tid")
        .expect("create shadow replacing dangling symlink");
    assert_eq!(
        fs::read_to_string(snap.shadow_path().join("hello.txt")).expect("read hello"),
        "world\n"
    );
    assert!(shadow_base.join(SHADOW_META_FILE).is_file());
    let leftovers: Vec<_> = fs::read_dir(&shadow_base)
        .expect("read shadow_base")
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
        .collect();
    assert!(leftovers.is_empty(), "temp meta files should be cleaned up");
}

#[cfg(unix)]
#[test]
fn test_shadow_create_is_atomic_on_copy_error_leaving_no_partial_dir() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempdir().expect("tempdir");
    let primary = temp.path().join("primary");
    let shadow_base = temp.path().join("shadow_base");
    fs::create_dir_all(&primary).expect("mkdir primary");
    fs::write(primary.join("ok.txt"), "ok\n").expect("write ok");
    let secret = primary.join("unreadable.txt");
    fs::write(&secret, "secret\n").expect("write secret");
    fs::set_permissions(&secret, fs::Permissions::from_mode(0o000)).expect("chmod 000");

    let res = ShadowSnapshot::create_in_base(&primary, &shadow_base, "atomic-tid");
    fs::set_permissions(&secret, fs::Permissions::from_mode(0o644)).expect("restore perms");

    // Note: if running as root in some containers, 000 might still be readable; guard accordingly.
    if res.is_err() {
        assert!(
            !shadow_base.join("atomic-tid").exists(),
            "failed shadow creation must not leave partial target directory"
        );
        let staging_leftovers: Vec<_> = fs::read_dir(&shadow_base)
            .expect("read shadow_base")
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains("staging"))
            .collect();
        assert!(
            staging_leftovers.is_empty(),
            "staging dir must be cleaned up on failure: {staging_leftovers:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn test_merge_back_does_not_delete_primary_file_on_eacces_in_shadow() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempdir().expect("tempdir");
    let primary = temp.path().join("primary");
    let shadow_base = temp.path().join("shadow_base");
    fs::create_dir_all(primary.join("nested")).expect("mkdir primary/nested");
    let keep = primary.join("nested/keep.txt");
    fs::write(&keep, "must survive\n").expect("write keep");

    let shadow = ShadowSnapshot::create_in_base(&primary, &shadow_base, "eacces-tid")
        .expect("create shadow");

    // Empty shadow/nested and set mode 0o444 (read without search/execute):
    // copy_directory_recursive read_dir succeeds, while symlink_metadata(shadow/nested/keep.txt) fails with EACCES.
    let shadow_nested = shadow.shadow_path().join("nested");
    fs::remove_file(shadow_nested.join("keep.txt")).expect("remove shadow file");
    fs::set_permissions(&shadow_nested, fs::Permissions::from_mode(0o444)).expect("chmod 0444");

    let merge_res = shadow.merge_back();
    fs::set_permissions(&shadow_nested, fs::Permissions::from_mode(0o755)).expect("restore 0755");

    assert!(
        merge_res.is_err(),
        "merge_back must propagate EACCES instead of deleting primary file"
    );
    assert!(
        keep.exists(),
        "primary file must NOT be deleted when shadow stat fails with EACCES"
    );
    assert_eq!(fs::read_to_string(&keep).expect("read keep"), "must survive\n");
}

#[test]
fn test_empty_file_add_and_delete_align_between_count_dirty_files_and_diff() {
    use grein_workspace::diff::count_dirty_files;
    use grein_workspace::driver::ShadowCopyIsolator;
    use grein_workspace::port::WorkspaceIsolationPort;

    let temp = tempdir().expect("tempdir");
    let primary = temp.path().join("primary");
    let shadow_base = temp.path().join("shadow_base");
    fs::create_dir_all(&primary).expect("mkdir primary");
    fs::write(primary.join("empty_deleted.txt"), "").expect("write empty deleted");

    let isolator = ShadowCopyIsolator::with_shadow_base(&shadow_base);
    let shadow_dir = isolator
        .open_thread_worktree(&primary, "empty-diff-tid", None)
        .expect("open shadow");

    fs::remove_file(shadow_dir.join("empty_deleted.txt")).expect("delete empty file");
    fs::write(shadow_dir.join("empty_added.txt"), "").expect("add empty file");

    let dirty = count_dirty_files(&primary, &shadow_dir, &[]).expect("count dirty");
    assert_eq!(dirty, 2);

    let diff = compute_directory_diff(&primary, &shadow_dir).expect("compute diff");
    assert!(
        diff.contains("empty_added.txt"),
        "diff must include newly added empty file:\n{diff}"
    );
    assert!(
        diff.contains("empty_deleted.txt"),
        "diff must include deleted empty file:\n{diff}"
    );

    let rm_err = isolator
        .remove_worktree(&primary, &shadow_dir, false, false)
        .expect_err("non-force remove_worktree must refuse shadow with added/deleted empty files");
    assert!(rm_err.to_string().contains("uncommitted changes"));
}

#[cfg(unix)]
#[test]
fn test_shadow_copy_preserves_executable_mode() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempdir().expect("tempdir");
    let primary = temp.path().join("primary");
    let shadow_base = temp.path().join("shadow_base");
    fs::create_dir_all(&primary).expect("mkdir primary");
    let script = primary.join("run.sh");
    fs::write(&script, "#!/bin/sh\necho hi\n").expect("write script");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod 755");

    let shadow = ShadowSnapshot::create_in_base(&primary, &shadow_base, "mode-tid")
        .expect("create shadow");
    let mode = fs::metadata(shadow.shadow_path().join("run.sh"))
        .expect("meta")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o755);
}
