use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use grein_core::port::dto::PtyScreenSnapshot;
use grein_workspace::driver::{
    GitCliInspector, GitWorktreeDriver, PtyShellExecutor, ShadowCopyIsolator, UnixPtySpawner,
};
use grein_workspace::port::{
    GitInspectorPort, PtySpawnerPort, ShellExecOptions, ShellExecutorPort, TerminalPtyHandle,
    WorkspaceIsolationPort,
};
use grein_workspace::shadow::SHADOW_META_FILE;
use tempfile::{tempdir, TempDir};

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

fn init_git_repo() -> TempDir {
    let temp = TempDir::new().expect("tempdir");
    let root = temp.path();
    let run = |args: &[&str]| {
        let status = Command::new("git")
            .args(args)
            .current_dir(root)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .status()
            .expect("run git");
        assert!(status.success(), "git {args:?} failed");
    };
    run(&["init"]);
    run(&["config", "user.name", "Test"]);
    run(&["config", "user.email", "test@example.com"]);
    fs::write(root.join("README.md"), "# Grein\n").expect("write readme");
    run(&["add", "."]);
    run(&["commit", "-m", "initial"]);
    temp
}

#[test]
fn git_worktree_driver_and_inspector_ports_operate_via_trait_objects() {
    let repo = init_git_repo();
    let repo_canon = fs::canonicalize(repo.path()).expect("canon repo");
    fs::write(repo.path().join("untracked.txt"), "hello\n").expect("write untracked");

    let inspector: Arc<dyn GitInspectorPort> = Arc::new(GitCliInspector::new());
    assert_eq!(
        inspector.resolve_primary_repo_root(repo.path()),
        Some(repo_canon.clone())
    );
    assert_eq!(
        inspector.resolve_worktree_toplevel(repo.path()),
        Some(repo_canon.clone())
    );
    let status = inspector
        .inspect_git_status(repo.path())
        .expect("git status");
    assert_eq!(status.dirty_count, 1);
    assert!(!status.is_worktree);
    let files = inspector.list_workspace_files(repo.path(), 50);
    assert!(files.contains(&"README.md".to_string()));
    assert!(files.contains(&"untracked.txt".to_string()));

    let xdg_data = tempdir().expect("xdg data tempdir");
    let _env_guard = EnvVarGuard::set("GREIN_DATA_DIR", xdg_data.path());

    let isolation: Arc<dyn WorkspaceIsolationPort> = Arc::new(GitWorktreeDriver::new());
    let wt_path = isolation
        .open_thread_worktree(repo.path(), "thread-port-1", None)
        .expect("open thread worktree");
    assert!(wt_path.is_dir());
    let expected_wt_base = grein_core::paths::worktrees_dir_for_repo(&repo_canon);
    let expected_wt_base = fs::canonicalize(&expected_wt_base).unwrap_or(expected_wt_base);
    assert!(wt_path.starts_with(&expected_wt_base));
    assert!(!repo_canon.join(".grein").exists());
    assert_eq!(
        inspector.resolve_primary_repo_root(&wt_path),
        Some(repo_canon.clone())
    );
    assert_eq!(
        inspector.resolve_worktree_toplevel(&wt_path),
        Some(wt_path.clone())
    );

    // Re-opening from inside the isolated worktree is idempotent.
    let same_wt = isolation
        .open_thread_worktree(repo.path(), "thread-port-1", Some(&wt_path))
        .expect("idempotent reopen");
    assert_eq!(same_wt, wt_path);

    let listed = isolation.list_worktrees(std::slice::from_ref(&repo_canon), Some(&repo_canon));
    assert_eq!(listed.len(), 2);
    assert!(listed.iter().any(|w| w.is_primary && w.path == repo_canon));
    assert!(listed.iter().any(|w| !w.is_primary && w.is_grein_managed && w.path == wt_path));

    fs::write(wt_path.join("README.md"), "# Modified\n").expect("modify worktree");
    let preview = isolation.diff_preview(&wt_path, 50);
    assert!(preview.contains("Modified"), "diff preview:\n{preview}");

    assert!(isolation
        .remove_worktree(&repo_canon, &wt_path, false, true)
        .is_err());
    isolation
        .remove_worktree(&repo_canon, &wt_path, true, true)
        .expect("force remove");
    assert!(!wt_path.exists());

    let prune_msg = isolation
        .prune_worktrees(&repo_canon)
        .expect("prune worktrees");
    assert!(!prune_msg.is_empty());

    let non_git = tempdir().expect("non git tempdir");
    assert!(isolation
        .open_thread_worktree(non_git.path(), "t1", None)
        .is_err());
}

#[test]
fn shadow_copy_isolator_implements_workspace_isolation_port_for_non_git_dirs() {
    let xdg_cache = tempdir().expect("xdg cache tempdir");
    let _env_guard = EnvVarGuard::set("GREIN_CACHE_DIR", xdg_cache.path());

    let dir = tempdir().expect("tempdir");
    let root = fs::canonicalize(dir.path()).expect("canon root");
    fs::write(root.join("notes.txt"), "v1\n").expect("write notes");

    let isolator: Arc<dyn WorkspaceIsolationPort> = Arc::new(ShadowCopyIsolator::new());
    let shadow_dir = isolator
        .open_thread_worktree(&root, "thread-shadow-1", None)
        .expect("open shadow");
    assert!(shadow_dir.is_dir());
    let expected_shadow_base = grein_core::paths::shadow_dir_for_workspace(&root);
    let expected_shadow_base_canon =
        fs::canonicalize(&expected_shadow_base).unwrap_or(expected_shadow_base.clone());
    assert!(shadow_dir.starts_with(&expected_shadow_base_canon));
    assert!(expected_shadow_base.join(SHADOW_META_FILE).is_file());
    assert!(!root.join(".grein").exists());
    assert_eq!(
        fs::read_to_string(shadow_dir.join("notes.txt")).expect("read shadow notes"),
        "v1\n"
    );

    // Idempotent reopen preserves existing shadow edits.
    fs::write(shadow_dir.join("notes.txt"), "v2\n").expect("modify shadow");
    let reopened = isolator
        .open_thread_worktree(&root, "thread-shadow-1", Some(&shadow_dir))
        .expect("reopen shadow");
    assert_eq!(reopened, shadow_dir);
    assert_eq!(
        fs::read_to_string(reopened.join("notes.txt")).expect("read preserved shadow"),
        "v2\n"
    );

    let listed = isolator.list_worktrees(&[root.clone(), shadow_dir.clone()], Some(&root));
    assert_eq!(listed.len(), 2);
    let shadow_entry = listed
        .iter()
        .find(|w| !w.is_primary)
        .expect("shadow entry");
    assert!(shadow_entry.is_grein_managed);
    assert_eq!(shadow_entry.dirty_count, 1);

    let diff = isolator.diff_preview(&shadow_dir, 50);
    assert!(diff.contains("-v1") && diff.contains("+v2"), "diff:\n{diff}");

    assert!(isolator
        .remove_worktree(&root, &shadow_dir, false, false)
        .is_err());
    isolator
        .remove_worktree(&root, &shadow_dir, true, false)
        .expect("force remove shadow");
    assert!(!shadow_dir.exists());

    let pruned = isolator.prune_worktrees(&root).expect("prune shadow");
    assert!(pruned.contains("clean"));
    assert!(!expected_shadow_base.exists());
}

#[test]
fn shadow_copy_isolator_excludes_nested_cache_and_shadow_dirs_from_diff() {
    let temp = tempdir().expect("tempdir");
    let primary_dir = temp.path().join("home-sim");
    fs::create_dir_all(primary_dir.join("docs")).expect("create docs dir");
    fs::write(primary_dir.join("notes.txt"), "hello\n").expect("write notes");
    fs::write(primary_dir.join("docs/guide.md"), "guide\n").expect("write guide");
    let primary_canon = fs::canonicalize(&primary_dir).expect("canon primary");

    let xdg_cache = primary_canon.join(".cache/grein");
    fs::create_dir_all(xdg_cache.join("logs")).expect("create nested cache logs dir");
    fs::write(xdg_cache.join("logs/daemon.log"), "cache log line\n").expect("write cache log");
    let _env_guard = EnvVarGuard::set("GREIN_CACHE_DIR", &xdg_cache);

    let isolator: Arc<dyn WorkspaceIsolationPort> = Arc::new(ShadowCopyIsolator::new());
    let shadow_dir = isolator
        .open_thread_worktree(&primary_canon, "thread-home-1", None)
        .expect("open nested shadow");

    let listed = isolator.list_worktrees(std::slice::from_ref(&primary_canon), Some(&primary_canon));
    let shadow_entry = listed
        .iter()
        .find(|w| !w.is_primary && w.path == shadow_dir)
        .expect("shadow entry must be listed");
    assert_eq!(
        shadow_entry.dirty_count, 0,
        "nested cache/shadow dirs must not produce phantom dirty files"
    );

    let preview = isolator.diff_preview(&shadow_dir, 50);
    assert!(
        preview.starts_with("Clean working tree"),
        "expected clean diff preview without phantom cache diffs, got:\n{preview}"
    );

    isolator
        .remove_worktree(&primary_canon, &shadow_dir, false, false)
        .expect("non-forced remove_worktree must succeed when only nested cache/shadow dirs exist");
    assert!(!shadow_dir.exists());

    // Real edits in nested shadow are still detected, while cache/shadow dirs remain excluded.
    let shadow_dir_dirty = isolator
        .open_thread_worktree(&primary_canon, "thread-home-2", None)
        .expect("open second nested shadow");
    fs::write(shadow_dir_dirty.join("notes.txt"), "edited\n").expect("edit shadow notes");

    let listed_dirty =
        isolator.list_worktrees(std::slice::from_ref(&primary_canon), Some(&primary_canon));
    let dirty_entry = listed_dirty
        .iter()
        .find(|w| !w.is_primary && w.path == shadow_dir_dirty)
        .expect("dirty shadow entry must be listed");
    assert_eq!(dirty_entry.dirty_count, 1);

    let dirty_preview = isolator.diff_preview(&shadow_dir_dirty, 50);
    assert!(
        dirty_preview.contains("-hello") && dirty_preview.contains("+edited"),
        "expected real edit in diff preview:\n{dirty_preview}"
    );
    assert!(
        !dirty_preview.contains("daemon.log") && !dirty_preview.contains(".cache/grein"),
        "cache paths must not appear in diff preview:\n{dirty_preview}"
    );
    assert!(isolator
        .remove_worktree(&primary_canon, &shadow_dir_dirty, false, false)
        .is_err());
    isolator
        .remove_worktree(&primary_canon, &shadow_dir_dirty, true, false)
        .expect("force remove dirty nested shadow");
    assert!(!shadow_dir_dirty.exists());
}

#[test]
fn unix_pty_spawner_and_terminal_pty_handle_ports_cover_full_lifecycle() {
    let dir1 = tempdir().expect("dir1");
    let dir2 = tempdir().expect("dir2");
    let canon_dir2 = fs::canonicalize(dir2.path()).expect("canon dir2");

    let signal = Arc::new((Mutex::new(0u64), Condvar::new()));
    let on_update: Arc<dyn Fn() + Send + Sync> = {
        let sig = Arc::clone(&signal);
        Arc::new(move || {
            let mut g = sig.0.lock().expect("lock");
            *g += 1;
            sig.1.notify_all();
        })
    };

    let spawner: Arc<dyn PtySpawnerPort> = Arc::new(UnixPtySpawner::new());
    let handle: Arc<dyn TerminalPtyHandle> = spawner
        .spawn_with_env(
            dir1.path(),
            10,
            80,
            Some("/bin/sh"),
            &[("GREIN_PORT_ENV", "yes")],
            on_update,
        )
        .expect("spawn pty handle");

    assert!(handle.child_pid() > 0);
    assert!(!handle.is_exited());
    assert!(handle.live_cwd().is_some());

    handle
        .write_bytes(b"printf '\\033]2;PortTitle\\007'; i=1; while [ \"$i\" -le 20 ]; do printf 'LINE_%02d\\n' \"$i\"; i=$((i+1)); done; printf 'ENV=%s\\n' \"$GREIN_PORT_ENV\"\n")
        .expect("write script");

    let wait_until = |target: &Arc<dyn TerminalPtyHandle>, pred: &dyn Fn(&PtyScreenSnapshot) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut g = signal.0.lock().expect("lock");
        loop {
            let snap = target.snapshot();
            if pred(&snap) {
                return snap;
            }
            let rem = deadline.saturating_duration_since(Instant::now());
            assert!(!rem.is_zero(), "timed out; screen:\n{}", snap.plain_text());
            let (next, _) = signal
                .1
                .wait_timeout(g, rem.min(Duration::from_millis(25)))
                .expect("wait");
            g = next;
        }
    };

    wait_until(&handle, &|s| {
        s.plain_text().lines().any(|l| l.trim() == "ENV=yes")
    });
    assert_eq!(handle.terminal_title().as_deref(), Some("PortTitle"));

    assert!(handle.scroll(5) > 0);
    assert_eq!(handle.set_scrollback(0), 0);
    handle.resize(16, 100).expect("resize");
    assert_eq!(handle.snapshot().rows, 16);
    assert_eq!(handle.snapshot().cols, 100);

    let restarted = handle
        .restart_in_cwd(&canon_dir2)
        .expect("restart_in_cwd");
    assert_ne!(restarted.child_pid(), handle.child_pid());
    assert_eq!(restarted.snapshot().rows, 16);
    assert_eq!(restarted.snapshot().cols, 100);

    restarted
        .write_bytes(b"printf '\\n'; pwd\n")
        .expect("write pwd");
    let restarted_snap = wait_until(&restarted, &|s| {
        s.plain_text()
            .lines()
            .any(|l| l.trim() == canon_dir2.to_string_lossy())
    });
    assert!(!restarted_snap.exited);
    let _ = restarted.poll_os_cwd();

    restarted.write_bytes(b"exit 0\n").expect("exit shell");
    wait_until(&restarted, &|s| s.exited);
    assert!(restarted.is_exited());
    assert_eq!(restarted.live_cwd(), None);
}

#[test]
fn pty_shell_executor_implements_shell_executor_port() {
    let dir = tempdir().expect("tempdir");
    let executor: Arc<dyn ShellExecutorPort> = Arc::new(PtyShellExecutor::new());
    let res = executor
        .run_shell_command(
            dir.path(),
            "printf 'out-ok\\n'; printf 'err-ok\\n' >&2; exit 3",
            Duration::from_secs(5),
            4096,
        )
        .expect("run shell command");

    assert_eq!(res.stdout, "out-ok\n");
    assert_eq!(res.stderr, "err-ok\n");
    assert_eq!(res.exit_code, 3);
    assert!(!res.timed_out);
}

#[cfg(unix)]
#[test]
fn pty_shell_executor_enforces_parity_contracts() {
    let dir = tempdir().expect("tempdir");
    fs::create_dir(dir.path().join("alpha_dir")).expect("mkdir");
    fs::write(dir.path().join("beta.txt"), "hi\n").expect("write");

    let executor: Arc<dyn ShellExecutorPort> = Arc::new(PtyShellExecutor::new());

    let tty_and_size = executor
        .run_shell_command(
            dir.path(),
            "if command -v stty >/dev/null 2>&1; then stty size <&1; else echo NO_STTY; fi",
            Duration::from_secs(5),
            4096,
        )
        .expect("stty size check");
    assert_eq!(tty_and_size.exit_code, 0);
    if tty_and_size.stdout.trim() != "NO_STTY" {
        assert_eq!(tty_and_size.stdout.trim(), "40 120");
    }

    let ls_pipe = executor
        .run_shell_command(dir.path(), "ls -1 | cat", Duration::from_secs(5), 4096)
        .expect("ls pipe");
    assert_eq!(ls_pipe.exit_code, 0);
    assert!(
        !ls_pipe.stdout.contains("\x1b["),
        "pipe ls had ANSI: {:?}",
        ls_pipe.stdout
    );
    assert!(ls_pipe.stdout.contains("alpha_dir"));
    assert!(ls_pipe.stdout.contains("beta.txt"));

    let eof_res = executor
        .run_shell_command(dir.path(), "cat", Duration::from_secs(5), 1024)
        .expect("cat eof");
    assert_eq!(eof_res.exit_code, 0);
    assert!(!eof_res.timed_out);
    assert_eq!(eof_res.stdout, "");

    let sig_res = executor
        .run_shell_command(
            dir.path(),
            "sh -c 'kill -9 $$'",
            Duration::from_secs(5),
            1024,
        )
        .expect("sigkill exit");
    assert!(!sig_res.timed_out);
    assert_eq!(sig_res.exit_code, 137);

    let timeout_res = executor
        .run_shell_command(
            dir.path(),
            "sh -c 'sleep 30 & printf \"GC=%s\\n\" \"$!\"; wait'",
            Duration::from_millis(250),
            4096,
        )
        .expect("timeout kills grandchild");
    assert!(timeout_res.timed_out);
    assert_eq!(timeout_res.exit_code, -1);
    let gc_pid: libc::pid_t = timeout_res
        .stdout
        .lines()
        .find_map(|line| line.strip_prefix("GC="))
        .expect("grandchild pid printed")
        .trim()
        .parse()
        .expect("valid gc pid");
    let deadline = Instant::now() + Duration::from_millis(500);
    loop {
        let rc = unsafe { libc::kill(gc_pid, 0) };
        if rc == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "grandchild process {gc_pid} survived session timeout kill"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[allow(dead_code)]
fn assert_workspace_port_object_safety(
    _iso: Arc<dyn WorkspaceIsolationPort>,
    _git: Arc<dyn GitInspectorPort>,
    _spawner: Arc<dyn PtySpawnerPort>,
    _pty: Arc<dyn TerminalPtyHandle>,
    _shell: Arc<dyn ShellExecutorPort>,
    _p: PathBuf,
) {
}

#[test]
fn git_inspector_port_remote_org_repo_default_and_cli_impl() {
    struct DefaultOnlyInspector;

    impl GitInspectorPort for DefaultOnlyInspector {
        fn resolve_primary_repo_root(&self, _path: &std::path::Path) -> Option<PathBuf> {
            None
        }

        fn resolve_worktree_toplevel(&self, _path: &std::path::Path) -> Option<PathBuf> {
            None
        }

        fn inspect_git_status(
            &self,
            _path: &std::path::Path,
        ) -> Option<grein_workspace::git_status::RepoGitStatus> {
            None
        }

        fn list_workspace_files(&self, _root: &std::path::Path, _max_entries: usize) -> Vec<String> {
            Vec::new()
        }
    }

    let default_inspector: Arc<dyn GitInspectorPort> = Arc::new(DefaultOnlyInspector);
    let repo = init_git_repo();
    assert_eq!(default_inspector.remote_org_repo(repo.path()), None);

    let cli_inspector: Arc<dyn GitInspectorPort> = Arc::new(GitCliInspector::new());
    assert_eq!(cli_inspector.remote_org_repo(repo.path()), None);

    let status = Command::new("git")
        .args(["remote", "add", "origin", "https://github.com/grein-org/grein.git"])
        .current_dir(repo.path())
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .status()
        .expect("add remote");
    assert!(status.success());

    assert_eq!(
        cli_inspector.remote_org_repo(repo.path()).as_deref(),
        Some("grein-org/grein")
    );
}

#[test]
fn shell_executor_port_default_and_pty_with_options() {
    struct DefaultOnlyExecutor;

    impl ShellExecutorPort for DefaultOnlyExecutor {
        fn run_shell_command(
            &self,
            _cwd: &std::path::Path,
            command: &str,
            _timeout: Duration,
            _max_output_bytes: usize,
        ) -> std::io::Result<grein_core::port::dto::ShellCommandResult> {
            Ok(grein_core::port::dto::ShellCommandResult {
                command: command.to_string(),
                stdout: "delegated\n".to_string(),
                stderr: String::new(),
                exit_code: 0,
                timed_out: false,
            })
        }
    }

    let dir = tempdir().expect("tempdir");
    let opts = ShellExecOptions {
        interactive: true,
        rc_file: Some(dir.path().join("rc")),
    };
    let default_exec: Arc<dyn ShellExecutorPort> = Arc::new(DefaultOnlyExecutor);
    let delegated = default_exec
        .run_shell_command_with_options(dir.path(), "echo hi", Duration::from_secs(5), 1024, &opts)
        .expect("default delegation");
    assert_eq!(delegated.stdout, "delegated\n");

    let rc_file = dir.path().join("shellrc");
    fs::write(&rc_file, "port_fn() { printf 'PORT:%s:%s\\n' \"$1\" \"$GREIN_BANG\"; }\n")
        .expect("write rc");
    let pty_exec: Arc<dyn ShellExecutorPort> = Arc::new(PtyShellExecutor::new());
    let pty_res = pty_exec
        .run_shell_command_with_options(
            dir.path(),
            "port_fn ok",
            Duration::from_secs(5),
            4096,
            &ShellExecOptions {
                interactive: false,
                rc_file: Some(rc_file),
            },
        )
        .expect("pty with options");
    assert_eq!(pty_res.exit_code, 0, "stderr: {}", pty_res.stderr);
    assert_eq!(pty_res.stdout.trim(), "PORT:ok:1");
}
