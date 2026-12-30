use super::*;
use std::time::{SystemTime, UNIX_EPOCH};

fn unique_temp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "grein-paths-test-{label}-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn fnv1a64_matches_standard_test_vectors() {
    assert_eq!(fnv1a64_hex(""), "cbf29ce484222325");
    assert_eq!(fnv1a64_hex("a"), "af63dc4c8601ec8c");
    assert_eq!(fnv1a64_hex("foobar"), "85944171f73967e8");
}

#[test]
fn workspace_key_sanitizes_slug_and_hashes_canonical_path() {
    let root = unique_temp_dir("ws-key");
    let repo = root.join("My App (v2)!!___very-long-repository-name-exceeding-limit");
    fs::create_dir_all(&repo).expect("create repo dir");

    let key = WorkspaceKey::from_anchor(&repo);
    assert!(key.slug.len() <= 32);
    assert_eq!(key.slug, "my-app-v2-___very-long-repositor");
    assert!(!key.slug.starts_with('-'));
    assert!(!key.slug.ends_with('-'));
    assert!(!key.slug.ends_with('.'));
    assert_eq!(key.hash.len(), 16);
    assert!(key
        .hash
        .bytes()
        .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
    assert_eq!(key.dir_name(), format!("{}-{}", key.slug, key.hash));

    let dot_path = repo.join(".");
    let key_from_dot = WorkspaceKey::from_anchor(&dot_path);
    assert_eq!(key_from_dot, key);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn workspace_key_falls_back_to_workspace_when_slug_empty() {
    let key = WorkspaceKey::from_anchor(Path::new("/"));
    assert_eq!(key.slug, "workspace");
    assert_eq!(key.hash, fnv1a64_hex("/"));

    let punct = WorkspaceKey::from_anchor(Path::new("/nonexistent-dir-check/...---..."));
    assert_eq!(punct.slug, "workspace");

    let unicode = WorkspaceKey::from_anchor(Path::new("/nonexistent-dir-check/café repo"));
    assert_eq!(unicode.slug, "caf-repo");
}

#[test]
fn resolves_state_data_and_cache_precedence_and_filters_blank_values() {
    let state_override = resolve_state_base_from_env(
        Some(" /custom/state "),
        Some("/xdg/state"),
        Some("/home/user"),
    );
    assert_eq!(state_override, PathBuf::from("/custom/state"));

    let state_xdg =
        resolve_state_base_from_env(Some("   "), Some("/xdg/state"), Some("/home/user"));
    assert_eq!(state_xdg, PathBuf::from("/xdg/state/grein"));

    let state_home = resolve_state_base_from_env(None, Some(""), Some("/home/user"));
    assert_eq!(state_home, PathBuf::from("/home/user/.local/state/grein"));

    let state_tmp = resolve_state_base_from_env(None, None, Some("  "));
    assert_eq!(state_tmp, std::env::temp_dir().join("grein-state"));

    assert_eq!(
        resolve_data_base_from_env(Some("/custom/data"), Some("/xdg/data"), Some("/home/u")),
        PathBuf::from("/custom/data")
    );
    assert_eq!(
        resolve_data_base_from_env(None, Some("/xdg/data"), Some("/home/u")),
        PathBuf::from("/xdg/data/grein")
    );
    assert_eq!(
        resolve_data_base_from_env(None, None, Some("/home/u")),
        PathBuf::from("/home/u/.local/share/grein")
    );
    assert_eq!(
        resolve_data_base_from_env(None, None, None),
        std::env::temp_dir().join("grein-data")
    );

    assert_eq!(
        resolve_cache_base_from_env(Some("/custom/cache"), Some("/xdg/cache"), Some("/home/u")),
        PathBuf::from("/custom/cache")
    );
    assert_eq!(
        resolve_cache_base_from_env(None, Some("/xdg/cache"), Some("/home/u")),
        PathBuf::from("/xdg/cache/grein")
    );
    assert_eq!(
        resolve_cache_base_from_env(None, None, Some("/home/u")),
        PathBuf::from("/home/u/.cache/grein")
    );
    assert_eq!(
        resolve_cache_base_from_env(None, None, None),
        std::env::temp_dir().join("grein-cache")
    );
}

#[test]
fn resolves_runtime_base_precedence_and_short_temp_tags() {
    assert_eq!(
        resolve_runtime_base_from_env(
            Some("/custom/run"),
            Some("/run/user/1000"),
            Some("1000"),
            Some("/home/u"),
        ),
        PathBuf::from("/custom/run")
    );
    assert_eq!(
        resolve_runtime_base_from_env(None, Some("/run/user/1000"), Some("1000"), Some("/home/u"),),
        PathBuf::from("/run/user/1000/grein")
    );
    assert_eq!(
        resolve_runtime_base_from_env(
            None,
            Some(" "),
            Some("Alice_VeryLongUserName"),
            Some("/home/u"),
        ),
        std::env::temp_dir().join("grein-alice_verylo")
    );

    let home_hashed = resolve_runtime_base_from_env(None, None, None, Some("/home/alice"));
    let expected_hash = &fnv1a64_hex("/home/alice")[..8];
    assert_eq!(
        home_hashed,
        std::env::temp_dir().join(format!("grein-{expected_hash}"))
    );

    assert_eq!(
        resolve_runtime_base_from_env(None, None, Some("---"), None),
        std::env::temp_dir().join("grein-user")
    );
}

#[test]
fn builds_workspace_state_db_socket_worktree_and_shadow_paths() {
    let anchor = Path::new("/nonexistent/repo-alpha");
    let key = WorkspaceKey::from_anchor(anchor);

    let state_base = Path::new("/tmp/grein-state-root");
    let runtime_base = Path::new("/tmp/grein-run");
    let worktrees_base = Path::new("/tmp/grein-data/worktrees");
    let shadow_base = Path::new("/tmp/grein-cache/shadow");

    assert_eq!(
        workspace_state_dir_with_base(state_base, anchor),
        state_base.join("workspaces").join(key.dir_name())
    );
    assert_eq!(
        workspace_db_path_with_base(state_base, anchor),
        state_base
            .join("workspaces")
            .join(key.dir_name())
            .join("session.db")
    );
    let sock = workspace_socket_path_with_base(runtime_base, anchor);
    assert_eq!(sock, runtime_base.join(format!("{}.sock", key.hash)));
    assert!(sock.to_string_lossy().len() < 104);

    assert_eq!(
        worktrees_dir_for_repo_with_base(worktrees_base, anchor),
        worktrees_base.join(key.dir_name())
    );
    assert_eq!(
        shadow_dir_for_workspace_with_base(shadow_base, anchor),
        shadow_base.join(key.dir_name())
    );
}

#[test]
fn extracts_worktree_slug_and_subpath_for_unix_windows_and_custom_base() {
    assert_eq!(
        extract_worktree_slug_and_subpath_with_base(
            "/home/u/.local/share/grein/worktrees/myrepo-0123456789abcdef/feat-x",
            None,
        ),
        Some(("feat-x".to_string(), ""))
    );
    assert_eq!(
        extract_worktree_slug_and_subpath_with_base(
            "/home/u/.local/share/grein/worktrees/myrepo-0123456789abcdef/feat-x/crates/grein-tui/",
            None,
        ),
        Some(("feat-x".to_string(), "crates/grein-tui"))
    );
    assert_eq!(
        extract_worktree_slug_and_subpath_with_base(
            r"C:\Users\u\AppData\Local\grein\worktrees\myrepo-0123456789abcdef\feat-win\src\lib.rs",
            None,
        ),
        Some(("feat-win".to_string(), r"src\lib.rs"))
    );
    assert_eq!(
        extract_worktree_slug_and_subpath_with_base(
            "grein/worktrees/myrepo-0123456789abcdef/feat-rel/src",
            None,
        ),
        Some(("feat-rel".to_string(), "src"))
    );
    assert_eq!(
        extract_worktree_slug_and_subpath_with_base(
            "/custom/data/worktrees/myrepo-0123456789abcdef/feat-custom/crates/grein-core",
            Some(Path::new("/custom/data/worktrees")),
        ),
        Some(("feat-custom".to_string(), "crates/grein-core"))
    );
    assert_eq!(
        extract_worktree_slug_and_subpath_with_base(
            "/custom/data/worktrees/myrepo-0123456789abcdef",
            Some(Path::new("/custom/data/worktrees")),
        ),
        None
    );
    assert_eq!(
        extract_worktree_slug_and_subpath_with_base(
            "/custom/data/worktrees-other/myrepo-0123456789abcdef/feat-x",
            Some(Path::new("/custom/data/worktrees")),
        ),
        None
    );
    assert_eq!(
        extract_worktree_slug_and_subpath_with_base("/home/u/projects/grein", None),
        None
    );
}

#[test]
fn builds_global_state_db_log_socket_and_legacy_workspaces_paths() {
    let state_base = resolve_state_base_from_env(
        Some("/custom/state"),
        Some("/xdg/state"),
        Some("/home/alice"),
    );
    assert_eq!(state_base, PathBuf::from("/custom/state"));
    assert_eq!(
        global_session_db_path_with_base(&state_base),
        PathBuf::from("/custom/state/session.db")
    );
    assert_eq!(
        global_daemon_log_path_with_base(&state_base),
        PathBuf::from("/custom/state/daemon.log")
    );
    assert_eq!(
        legacy_workspaces_dir_with_base(&state_base),
        PathBuf::from("/custom/state/workspaces")
    );

    let xdg_state = resolve_state_base_from_env(None, Some("/xdg/state"), Some("/home/alice"));
    assert_eq!(
        global_session_db_path_with_base(&xdg_state),
        PathBuf::from("/xdg/state/grein/session.db")
    );

    let home_state = resolve_state_base_from_env(None, None, Some("/home/alice"));
    assert_eq!(
        global_session_db_path_with_base(&home_state),
        PathBuf::from("/home/alice/.local/state/grein/session.db")
    );

    let runtime_override = resolve_runtime_base_from_env(
        Some("/custom/run"),
        Some("/xdg/run"),
        Some("1000"),
        Some("/home/alice"),
    );
    assert_eq!(
        global_daemon_socket_path_with_base(&runtime_override),
        PathBuf::from("/custom/run/daemon.sock")
    );

    let runtime_xdg = resolve_runtime_base_from_env(
        None,
        Some("/run/user/1000"),
        Some("1000"),
        Some("/home/alice"),
    );
    assert_eq!(
        global_daemon_socket_path_with_base(&runtime_xdg),
        PathBuf::from("/run/user/1000/grein/daemon.sock")
    );

    let runtime_fallback = resolve_runtime_base_from_env(
        None,
        None,
        Some("Alice_VeryLongUserName"),
        Some("/home/alice"),
    );
    let fallback_sock = global_daemon_socket_path_with_base(&runtime_fallback);
    assert_eq!(
        fallback_sock,
        std::env::temp_dir()
            .join("grein-alice_verylo")
            .join("daemon.sock")
    );
    assert!(
        fallback_sock.to_string_lossy().len() < 104,
        "socket path {} must stay < 104 bytes",
        fallback_sock.display()
    );

    assert_eq!(
        global_session_db_path(),
        global_state_dir().join("session.db")
    );
    assert_eq!(
        global_daemon_log_path(),
        global_state_dir().join("daemon.log")
    );
    assert_eq!(legacy_workspaces_dir(), state_base_dir().join("workspaces"));
    assert_eq!(global_daemon_socket_path(), {
        let _guard = runtime_env_lock().lock().expect("env lock");
        runtime_base_dir().join("daemon.sock")
    });
}

static RUNTIME_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn runtime_env_lock() -> &'static std::sync::Mutex<()> {
    &RUNTIME_ENV_LOCK
}

#[cfg(unix)]
#[test]
fn runtime_base_dir_uses_effective_uid_when_env_unset() {
    let _guard = runtime_env_lock().lock().expect("env lock");
    let saved: Vec<(&str, Option<std::ffi::OsString>)> = [
        "GREIN_RUNTIME_DIR",
        "XDG_RUNTIME_DIR",
        "UID",
        "USER",
        "HOME",
    ]
    .into_iter()
    .map(|k| (k, std::env::var_os(k)))
    .collect();
    for (k, _) in &saved {
        std::env::remove_var(k);
    }
    let resolved = runtime_base_dir();
    for (k, v) in saved {
        match v {
            Some(val) => std::env::set_var(k, val),
            None => std::env::remove_var(k),
        }
    }
    let expected = std::env::temp_dir().join(format!("grein-{}", current_effective_uid()));
    assert_eq!(resolved, expected);
}

#[cfg(unix)]
#[test]
fn ensure_private_dir_enforces_0700_and_rejects_symlinks_and_files() {
    use std::os::unix::fs::PermissionsExt;

    let root = unique_temp_dir("private-dir");
    let nested = root.join("nested").join("run");
    ensure_private_dir(&nested).expect("create private dir");

    let meta = fs::symlink_metadata(&nested).expect("metadata");
    assert!(meta.file_type().is_dir());
    assert_eq!(meta.permissions().mode() & 0o777, 0o700);

    fs::set_permissions(&nested, fs::Permissions::from_mode(0o755)).expect("loosen mode");
    ensure_private_dir(&nested).expect("tighten existing dir");
    let tightened = fs::symlink_metadata(&nested).expect("tightened metadata");
    assert_eq!(tightened.permissions().mode() & 0o777, 0o700);

    let target = root.join("target-dir");
    fs::create_dir_all(&target).expect("target dir");
    fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).expect("target mode");
    let sym = root.join("sym-run");
    std::os::unix::fs::symlink(&target, &sym).expect("symlink");
    let sym_err = ensure_private_dir(&sym).expect_err("must reject symlink");
    assert_eq!(sym_err.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(
        fs::symlink_metadata(&target)
            .expect("target intact")
            .permissions()
            .mode()
            & 0o777,
        0o755
    );

    let sym_trailing = PathBuf::from(format!("{}/", sym.display()));
    let sym_trailing_err =
        ensure_private_dir(&sym_trailing).expect_err("must reject symlink with trailing slash");
    assert_eq!(sym_trailing_err.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(
        fs::symlink_metadata(&target)
            .expect("target still intact")
            .permissions()
            .mode()
            & 0o777,
        0o755
    );

    let dangling_sym = root.join("dangling-sym");
    std::os::unix::fs::symlink(root.join("missing-target"), &dangling_sym)
        .expect("dangling symlink");
    let dangling_err = ensure_private_dir(&dangling_sym).expect_err("must reject dangling symlink");
    assert_eq!(dangling_err.kind(), io::ErrorKind::PermissionDenied);

    let file_path = root.join("not-a-dir");
    fs::write(&file_path, b"x").expect("write file");
    assert!(ensure_private_dir(&file_path).is_err());
    assert!(ensure_private_dir(Path::new("")).is_err());

    for invalid in [".", "..", "sub/.", "sub/.//", "sub/..", "/"] {
        let err =
            ensure_private_dir(Path::new(invalid)).expect_err(&format!("must reject {invalid:?}"));
        assert_eq!(
            err.kind(),
            io::ErrorKind::InvalidInput,
            "expected InvalidInput for {invalid:?}, got {err:?}"
        );
    }

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn resolves_worktrees_base_env_precedence_and_tilde_expansion() {
    assert_eq!(
        resolve_worktrees_base_from_env(
            Some(" /custom/wt "),
            Some("/custom/data"),
            Some("/xdg/data"),
            Some("/home/alice"),
        ),
        PathBuf::from("/custom/wt")
    );
    assert_eq!(
        resolve_worktrees_base_from_env(
            Some("~/my-worktrees"),
            Some("/custom/data"),
            Some("/xdg/data"),
            Some("/home/alice"),
        ),
        PathBuf::from("/home/alice/my-worktrees")
    );
    assert_eq!(
        resolve_worktrees_base_from_env(
            Some("   "),
            Some("/custom/data"),
            Some("/xdg/data"),
            Some("/home/alice"),
        ),
        PathBuf::from("/custom/data/worktrees")
    );
    assert_eq!(
        resolve_default_worktrees_base_from_env(None, Some("/xdg/data"), Some("/home/alice")),
        PathBuf::from("/xdg/data/grein/worktrees")
    );
    assert_eq!(
        expand_tilde_with_home("~//etc", Some("/home/alice")),
        PathBuf::from("/home/alice/etc")
    );
    assert_eq!(
        expand_tilde_with_home("~other/wt", Some("/home/alice")),
        PathBuf::from("~other/wt")
    );
    assert_eq!(expand_tilde_with_home("~/wt", None), PathBuf::from("~/wt"));
}

#[test]
fn validate_worktree_root_dir_rejects_malformed_relative_and_traversal_paths() {
    let home = Path::new("/home/alice");
    let invalid = [
        "",
        "   ",
        "\t",
        "/tmp/bad\0null",
        "/tmp/bad\nline",
        "/tmp/bad\rcarriage",
        "worktrees",
        "./worktrees",
        "../worktrees",
        "~other/worktrees",
        "/tmp/a/../b",
        "/tmp/..",
        "/tmp/a/..//",
        "~/../etc",
        "/tmp/a/.",
        "/tmp/a/.//",
        "/tmp/.",
        "/.",
    ];

    for raw in invalid {
        let res = validate_worktree_root_dir_with_home(Path::new(raw), Some(home));
        assert!(res.is_err(), "expected validation failure for {raw:?}");
    }
    assert!(validate_worktree_root_dir_with_home(Path::new("~/wt"), None).is_err());
}

#[test]
fn validate_worktree_root_dir_rejects_bare_roots_home_and_system_trees() {
    let root = unique_temp_dir("wt-roots");
    let fake_home = root.join("alice-home");
    fs::create_dir_all(&fake_home).expect("create fake home");

    let bare_roots = [
        "/",
        "/tmp",
        "/tmp/",
        "/private/tmp",
        "/var",
        "/private/var",
        "/var/tmp",
        "/private/var/tmp",
        "/home",
        "/Users",
        "~",
        "~/",
    ];
    for raw in bare_roots {
        assert!(
            validate_worktree_root_dir_with_home(Path::new(raw), Some(&fake_home)).is_err(),
            "bare root {raw:?} must be rejected"
        );
    }
    assert!(
        validate_worktree_root_dir_with_home(&fake_home, Some(&fake_home)).is_err(),
        "bare HOME must be rejected"
    );

    let system_paths = [
        "/bin",
        "/bin/wt",
        "/sbin",
        "/sbin/wt",
        "/usr",
        "/usr/local/wt",
        "/etc",
        "/etc/grein-wt",
        "/private/etc",
        "/private/etc/grein-wt",
        "/proc",
        "/proc/self/wt",
        "/sys",
        "/sys/wt",
        "/dev",
        "/dev/shm/wt",
        "/boot",
        "/boot/wt",
        "/lib",
        "/lib/wt",
        "/lib64",
        "/lib64/wt",
        "/run",
        "/run/user/1000/wt",
        "/System",
        "/System/Volumes/wt",
        "/Library",
        "/Library/Grein",
        "/Applications",
        "/Applications/Grein",
        "/nix/store",
        "/nix/store/abc123-pkg/wt",
    ];
    for raw in system_paths {
        assert!(
            validate_worktree_root_dir_with_home(Path::new(raw), Some(&fake_home)).is_err(),
            "system path {raw:?} must be rejected"
        );
    }

    for git_path in [
        root.join(".git"),
        root.join(".git").join("wt"),
        root.join("sub").join(".GIT").join("wt"),
    ] {
        assert!(
            validate_worktree_root_dir_with_home(&git_path, Some(&fake_home)).is_err(),
            ".git path {} must be rejected",
            git_path.display()
        );
    }

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn validate_worktree_root_dir_allows_valid_temp_macos_and_home_subdirectories() {
    let root = unique_temp_dir("wt-valid");
    let fake_home = root.join("alice-home");
    fs::create_dir_all(&fake_home).expect("create fake home");

    let home_sub = validate_worktree_root_dir_with_home(Path::new("~/worktrees"), Some(&fake_home))
        .expect("tilde home subdir must succeed");
    assert_eq!(
        home_sub,
        fs::canonicalize(&fake_home)
            .expect("canon home")
            .join("worktrees")
    );

    let temp_sub = root.join("custom-worktrees");
    let resolved_sub = validate_worktree_root_dir_with_home(&temp_sub, Some(&fake_home))
        .expect("temp subdir must succeed");
    assert_eq!(
        resolved_sub,
        fs::canonicalize(&root)
            .expect("canon root")
            .join("custom-worktrees")
    );

    for allowed in [
        "/tmp/grein-allowed-wt-check",
        "/private/tmp/grein-allowed-wt-check",
        "/var/tmp/grein-allowed-wt-check",
        "/var/folders/ab/cd/T/grein-allowed-wt-check",
        "/private/var/folders/ab/cd/T/grein-allowed-wt-check",
    ] {
        assert!(
            validate_worktree_root_dir_with_home(Path::new(allowed), Some(&fake_home)).is_ok(),
            "expected valid path {allowed:?} to succeed"
        );
    }

    let _ = fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn validate_worktree_root_rejects_non_directories_and_symlink_bypasses() {
    let root = unique_temp_dir("wt-symlinks");
    let fake_home = root.join("alice-home");
    let repo = root.join("my-repo");
    fs::create_dir_all(&fake_home).expect("create fake home");
    fs::create_dir_all(repo.join(".git")).expect("create repo .git");
    fs::create_dir_all(repo.join("sub")).expect("create repo sub");

    let regular_file = root.join("file.txt");
    fs::write(&regular_file, b"not a dir").expect("write file");
    assert!(validate_worktree_root_dir_with_home(&regular_file, Some(&fake_home)).is_err());
    assert!(
        validate_worktree_root_dir_with_home(&regular_file.join("child"), Some(&fake_home))
            .is_err()
    );

    let sym_to_file = root.join("sym-file");
    std::os::unix::fs::symlink(&regular_file, &sym_to_file).expect("symlink file");
    assert!(validate_worktree_root_dir_with_home(&sym_to_file, Some(&fake_home)).is_err());

    let fifo_path = root.join("named-pipe");
    let fifo_status = std::process::Command::new("mkfifo")
        .arg(&fifo_path)
        .status();
    if fifo_status.is_ok_and(|s| s.success()) {
        assert!(validate_worktree_root_dir_with_home(&fifo_path, Some(&fake_home)).is_err());
    }

    let sym_to_etc = root.join("sym-etc");
    std::os::unix::fs::symlink("/etc", &sym_to_etc).expect("symlink etc");
    assert!(validate_worktree_root_dir_with_home(&sym_to_etc, Some(&fake_home)).is_err());
    assert!(
        validate_worktree_root_dir_with_home(&sym_to_etc.join("grein-wt"), Some(&fake_home))
            .is_err()
    );

    let dangling_etc = root.join("dangling-etc");
    std::os::unix::fs::symlink("/etc/grein-nonexistent-subdir", &dangling_etc)
        .expect("dangling symlink etc");
    assert!(validate_worktree_root_dir_with_home(&dangling_etc, Some(&fake_home)).is_err());

    let sym_to_home = root.join("sym-home");
    std::os::unix::fs::symlink(&fake_home, &sym_to_home).expect("symlink home");
    assert!(validate_worktree_root_dir_with_home(&sym_to_home, Some(&fake_home)).is_err());

    let loop_a = root.join("loop-a");
    let loop_b = root.join("loop-b");
    std::os::unix::fs::symlink(&loop_b, &loop_a).expect("loop a");
    std::os::unix::fs::symlink(&loop_a, &loop_b).expect("loop b");
    assert!(validate_worktree_root_dir_with_home(&loop_a, Some(&fake_home)).is_err());

    let sym_to_repo_git = root.join("sym-repo-git");
    std::os::unix::fs::symlink(repo.join(".git"), &sym_to_repo_git).expect("symlink .git");
    assert!(
        validate_worktree_root_for_repo_with_home(&sym_to_repo_git, &repo, Some(&fake_home))
            .is_err()
    );

    let sym_to_repo_sub = root.join("sym-repo-sub");
    std::os::unix::fs::symlink(repo.join("sub"), &sym_to_repo_sub).expect("symlink repo sub");
    assert!(
        validate_worktree_root_for_repo_with_home(&sym_to_repo_sub, &repo, Some(&fake_home))
            .is_err()
    );

    assert!(validate_worktree_root_for_repo_with_home(&repo, &repo, Some(&fake_home)).is_err());
    assert!(
        validate_worktree_root_for_repo_with_home(&repo.join("wt"), &repo, Some(&fake_home))
            .is_err()
    );

    let overlap_base = root.join("overlap-base");
    fs::create_dir_all(&overlap_base).expect("mkdir overlap");
    let computed_repo_dir = worktrees_dir_for_repo_with_base(&overlap_base, &repo);
    std::os::unix::fs::symlink(&repo, &computed_repo_dir).expect("symlink computed repo wt dir");
    assert!(
        validate_worktree_root_for_repo_with_home(&overlap_base, &repo, Some(&fake_home)).is_err()
    );

    let sibling_wt = root.join("sibling-worktrees");
    assert!(
        validate_worktree_root_for_repo_with_home(&sibling_wt, &repo, Some(&fake_home)).is_ok()
    );

    let _ = fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn validate_worktree_root_for_repo_rejects_computed_repo_dir_symlink_to_forbidden_roots() {
    let root = unique_temp_dir("wt-computed-escape");
    let fake_home = root.join("alice-home");
    let repo = root.join("my-repo");
    fs::create_dir_all(&fake_home).expect("create fake home");
    fs::create_dir_all(&repo).expect("create repo");

    for (label, target) in [
        ("etc", Path::new("/etc")),
        ("tmp", Path::new("/tmp")),
        ("root", Path::new("/")),
        ("home", fake_home.as_path()),
    ] {
        let base = root.join(format!("escape-{label}"));
        fs::create_dir_all(&base).expect("mkdir base");
        let computed = worktrees_dir_for_repo_with_base(&base, &repo);
        std::os::unix::fs::symlink(target, &computed).expect("symlink computed repo dir");
        assert!(
            validate_worktree_root_for_repo_with_home(&base, &repo, Some(&fake_home)).is_err(),
            "computed repo worktree dir symlink to {label} must be rejected"
        );
    }

    let _ = fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn validate_worktree_root_rejects_dangling_symlink_via_symlink_parent_traversal() {
    let root = unique_temp_dir("wt-dangling-via");
    let fake_home = root.join("alice-home");
    let home_sub = fake_home.join("sub");
    let git_objects = root.join("repo").join(".git").join("objects");
    fs::create_dir_all(&home_sub).expect("create home sub");
    fs::create_dir_all(&git_objects).expect("create .git/objects");

    let via_home_sub = root.join("via-home");
    std::os::unix::fs::symlink(&home_sub, &via_home_sub).expect("symlink via-home");
    let escape_home = root.join("escape-home");
    std::os::unix::fs::symlink(via_home_sub.join(".."), &escape_home).expect("symlink escape-home");
    assert!(
        validate_worktree_root_dir_with_home(&escape_home, Some(&fake_home)).is_err(),
        "symlink via-home/.. resolving to bare HOME must be rejected"
    );

    let via_git = root.join("via-git");
    std::os::unix::fs::symlink(&git_objects, &via_git).expect("symlink via-git");
    let escape_git = root.join("escape-git");
    std::os::unix::fs::symlink(via_git.join("..").join("grein-wt"), &escape_git)
        .expect("dangling symlink via-git/../grein-wt");
    assert!(
        validate_worktree_root_dir_with_home(&escape_git, Some(&fake_home)).is_err(),
        "dangling symlink via-git/../grein-wt resolving under .git must be rejected"
    );

    if Path::new("/etc/ssl").is_dir() {
        let via_etc = root.join("via-etc");
        std::os::unix::fs::symlink("/etc/ssl", &via_etc).expect("symlink via-etc");
        let escape_etc = root.join("escape-etc");
        std::os::unix::fs::symlink(via_etc.join("..").join("grein-wt"), &escape_etc)
            .expect("dangling symlink via-etc/../grein-wt");
        assert!(
            validate_worktree_root_dir_with_home(&escape_etc, Some(&fake_home)).is_err(),
            "dangling symlink via-etc/../grein-wt resolving to /etc/grein-wt must be rejected"
        );
    }

    let _ = fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn validate_worktree_root_canonicalizes_deepest_existing_prefix_and_case_variants() {
    let root = unique_temp_dir("wt-canon-prefix");
    let fake_home = root.join("AliceHome");
    let repo = root.join("MyRepo");
    let custom_dir = root.join("CustomWt");
    fs::create_dir_all(&fake_home).expect("create fake home");
    fs::create_dir_all(&repo).expect("create repo");
    fs::create_dir_all(&custom_dir).expect("create custom dir");

    let canon_custom = fs::canonicalize(&custom_dir).expect("canon custom");
    assert_eq!(
        validate_worktree_root_dir_with_home(&custom_dir, Some(&fake_home))
            .expect("existing dir canonicalized"),
        canon_custom
    );
    assert_eq!(
        validate_worktree_root_dir_with_home(
            &custom_dir.join("new-sub").join("leaf"),
            Some(&fake_home)
        )
        .expect("nonexistent tail preserves canonicalized existing prefix"),
        canon_custom.join("new-sub").join("leaf")
    );

    if root.join("customwt").is_dir() {
        assert_eq!(
            validate_worktree_root_dir_with_home(&root.join("customwt"), Some(&fake_home))
                .expect("case-varied existing dir canonicalized"),
            canon_custom
        );
        assert_eq!(
            validate_worktree_root_dir_with_home(
                &root.join("customwt").join("nested"),
                Some(&fake_home)
            )
            .expect("case-varied existing prefix canonicalized"),
            canon_custom.join("nested")
        );
        assert!(
            validate_worktree_root_dir_with_home(&root.join("alicehome"), Some(&fake_home))
                .is_err(),
            "case-varied bare HOME must be rejected on case-insensitive filesystems"
        );
        assert!(
            validate_worktree_root_for_repo_with_home(
                &root.join("myrepo").join("wt"),
                &repo,
                Some(&fake_home)
            )
            .is_err(),
            "case-varied nested repo worktree root must be rejected on case-insensitive filesystems"
        );
        if Path::new("/Applications").is_dir() {
            assert!(
                validate_worktree_root_dir_with_home(
                    Path::new("/applications/grein-wt"),
                    Some(&fake_home)
                )
                .is_err(),
                "case-varied /applications/grein-wt must be rejected"
            );
        }
        if Path::new("/private/etc").is_dir() {
            assert!(
                validate_worktree_root_dir_with_home(
                    Path::new("/private/ETC/grein-wt"),
                    Some(&fake_home)
                )
                .is_err(),
                "case-varied /private/ETC/grein-wt must be rejected"
            );
        }
    }

    let _ = fs::remove_dir_all(&root);
}
