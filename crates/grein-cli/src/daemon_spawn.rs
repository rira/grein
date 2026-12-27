use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use grein_core::paths::{legacy_workspaces_dir, workspace_db_path, WorkspaceKey};
use grein_core::storage::sqlite::SqliteStorage;

const SPAWN_POLL_INTERVAL: Duration = Duration::from_millis(15);
const SPAWN_READY_TIMEOUT: Duration = Duration::from_secs(3);
const LOCK_WAIT_TIMEOUT: Duration = Duration::from_secs(5);
const LOG_TAIL_MAX_BYTES: usize = 2048;

trait AdvisoryFileLock: Send + Sync {
    fn try_lock_exclusive(&self, file: &File) -> io::Result<bool>;
    fn unlock(&self, file: &File) -> io::Result<()>;
}

#[derive(Debug, Clone, Copy, Default)]
struct LibcAdvisoryFileLock;

impl AdvisoryFileLock for LibcAdvisoryFileLock {
    fn try_lock_exclusive(&self, file: &File) -> io::Result<bool> {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            loop {
                // SAFETY: `file.as_raw_fd()` is an open descriptor owned by `file`.
                let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
                if rc == 0 {
                    return Ok(true);
                }
                let err = io::Error::last_os_error();
                match err.kind() {
                    io::ErrorKind::Interrupted => continue,
                    io::ErrorKind::WouldBlock => return Ok(false),
                    _ => return Err(err),
                }
            }
        }
        #[cfg(not(unix))]
        {
            let _ = file;
            Ok(true)
        }
    }

    fn unlock(&self, file: &File) -> io::Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            // SAFETY: `file.as_raw_fd()` stays open while `file` is borrowed by `unlock`.
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) };
            if rc == 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        }
        #[cfg(not(unix))]
        {
            let _ = file;
            Ok(())
        }
    }
}

pub fn spawn_lock_path_for_socket(socket_path: &Path) -> PathBuf {
    let parent = socket_path.parent().unwrap_or_else(|| Path::new("."));
    let stem = socket_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("daemon");
    parent.join(format!("{stem}.spawn.lock"))
}

pub(crate) struct SpawnLockGuard {
    file: File,
}

#[cfg(unix)]
impl Drop for SpawnLockGuard {
    fn drop(&mut self) {
        // Explicit `LOCK_UN` releases the open-file-description lock even if a concurrent fork
        // momentarily duplicated the descriptor before `execve`.
        let _ = LibcAdvisoryFileLock.unlock(&self.file);
    }
}

enum LockOutcome {
    Acquired(SpawnLockGuard),
    DaemonReady,
}

fn open_spawn_lock_file(lock_path: &Path) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let file = match opts.open(lock_path) {
        Ok(f) => f,
        #[cfg(unix)]
        Err(err) if err.raw_os_error() == Some(libc::ELOOP) => {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("refusing symlink spawn lock {}", lock_path.display()),
            ));
        }
        Err(err) => return Err(err),
    };

    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("spawn lock {} is not a regular file", lock_path.display()),
            ));
        }
        let expected_uid = crate::daemon::current_euid();
        if meta.uid() != expected_uid {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "spawn lock {} is owned by uid {}, expected {}",
                    lock_path.display(),
                    meta.uid(),
                    expected_uid
                ),
            ));
        }
        if (meta.permissions().mode() & 0o077) != 0 {
            let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
        }
    }

    Ok(file)
}

pub(crate) fn acquire_spawn_lock_for_direct_start(
    socket_path: &Path,
) -> io::Result<SpawnLockGuard> {
    crate::daemon::ensure_secure_socket_parent(socket_path)?;
    let lock_path = spawn_lock_path_for_socket(socket_path);
    let file = open_spawn_lock_file(&lock_path)?;
    let deadline = Instant::now() + LOCK_WAIT_TIMEOUT;
    loop {
        if try_flock_exclusive(&file)? {
            return Ok(SpawnLockGuard { file });
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("timed out waiting for spawn lock {}", lock_path.display()),
            ));
        }
        std::thread::sleep(SPAWN_POLL_INTERVAL);
    }
}

fn try_flock_exclusive(file: &File) -> io::Result<bool> {
    LibcAdvisoryFileLock.try_lock_exclusive(file)
}

fn acquire_spawn_lock(socket_path: &Path, lock_path: &Path) -> io::Result<LockOutcome> {
    let file = open_spawn_lock_file(lock_path)?;
    let deadline = Instant::now() + LOCK_WAIT_TIMEOUT;
    loop {
        if crate::daemon_ctl::is_live_non_symlink_socket(socket_path) {
            return Ok(LockOutcome::DaemonReady);
        }
        if try_flock_exclusive(&file)? {
            let guard = SpawnLockGuard { file };
            if crate::daemon_ctl::is_live_non_symlink_socket(socket_path) {
                return Ok(LockOutcome::DaemonReady);
            }
            return Ok(LockOutcome::Acquired(guard));
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("timed out waiting for spawn lock {}", lock_path.display()),
            ));
        }
        std::thread::sleep(SPAWN_POLL_INTERVAL);
    }
}

fn open_log_stdio(log_path: &Path) -> (Stdio, Stdio) {
    if let Some(parent) = log_path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = fs::create_dir_all(parent);
        }
    }
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    match opts.open(log_path) {
        Ok(file) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                match file.metadata() {
                    Ok(meta) if meta.is_file() && meta.uid() == crate::daemon::current_euid() => {}
                    _ => return (Stdio::null(), Stdio::null()),
                }
            }
            match file.try_clone() {
                Ok(err_file) => (Stdio::from(file), Stdio::from(err_file)),
                Err(_) => (Stdio::from(file), Stdio::null()),
            }
        }
        Err(_) => (Stdio::null(), Stdio::null()),
    }
}

fn read_log_tail(log_path: &Path) -> String {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let Ok(mut file) = opts.open(log_path) else {
        return String::new();
    };
    let Ok(meta) = file.metadata() else {
        return String::new();
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if !meta.is_file() || meta.uid() != crate::daemon::current_euid() {
            return String::new();
        }
    }
    #[cfg(not(unix))]
    if !meta.is_file() {
        return String::new();
    }
    let len = meta.len();
    let max_bytes = LOG_TAIL_MAX_BYTES as u64;
    let start_pos = len.saturating_sub(max_bytes);
    if file.seek(SeekFrom::Start(start_pos)).is_err() {
        return String::new();
    }
    let mut buf =
        Vec::with_capacity(usize::try_from(len.min(max_bytes)).unwrap_or(LOG_TAIL_MAX_BYTES));
    if file.take(max_bytes).read_to_end(&mut buf).is_err() {
        return String::new();
    }
    let text = String::from_utf8_lossy(&buf);
    let lines: Vec<&str> = text.lines().collect();
    let tail_start = lines.len().saturating_sub(20);
    lines[tail_start..].join("\n").trim().to_string()
}

pub fn ensure_background_daemon_running(
    socket_path: &Path,
    db_path: &Path,
    log_path: &Path,
) -> io::Result<()> {
    if fs::symlink_metadata(socket_path).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("refusing symlink socket path {}", socket_path.display()),
        ));
    }
    if crate::daemon_ctl::is_live_non_symlink_socket(socket_path) {
        return Ok(());
    }
    let argv0 = std::env::args_os().next();
    let exe = crate::bootstrap::exec_reload::resolve_reload_executable(argv0.as_deref());
    ensure_background_daemon_running_with_exe(&exe, socket_path, db_path, log_path)
}

fn spawn_with_etxtbsy_retry(cmd: &mut Command) -> io::Result<std::process::Child> {
    #[cfg(unix)]
    {
        // Work around multi-threaded Linux fork()/execve() ETXTBSY races when
        // another thread briefly holds a writable descriptor before CLOEXEC exec.
        for _ in 0..10 {
            match cmd.spawn() {
                Ok(child) => return Ok(child),
                Err(err) if err.raw_os_error() == Some(libc::ETXTBSY) => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(err) => return Err(err),
            }
        }
    }
    cmd.spawn()
}

pub(crate) fn ensure_background_daemon_running_with_exe(
    exe: &Path,
    socket_path: &Path,
    db_path: &Path,
    log_path: &Path,
) -> io::Result<()> {
    ensure_background_daemon_running_with_timeout(
        exe,
        socket_path,
        db_path,
        log_path,
        SPAWN_READY_TIMEOUT,
    )
}

pub(crate) fn ensure_background_daemon_running_with_timeout(
    exe: &Path,
    socket_path: &Path,
    db_path: &Path,
    log_path: &Path,
    ready_timeout: Duration,
) -> io::Result<()> {
    if fs::symlink_metadata(socket_path).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("refusing symlink socket path {}", socket_path.display()),
        ));
    }
    if crate::daemon_ctl::is_live_non_symlink_socket(socket_path) {
        return Ok(());
    }
    crate::daemon::ensure_secure_socket_parent(socket_path)?;

    let lock_path = spawn_lock_path_for_socket(socket_path);
    let _guard = match acquire_spawn_lock(socket_path, &lock_path)? {
        LockOutcome::DaemonReady => return Ok(()),
        LockOutcome::Acquired(guard) => guard,
    };

    if crate::daemon_ctl::is_live_non_symlink_socket(socket_path) {
        return Ok(());
    }

    let (stdout_stdio, stderr_stdio) = open_log_stdio(log_path);
    let mut cmd = Command::new(exe);
    cmd.args(["daemon", "start", "--socket"])
        .arg(socket_path)
        .arg("--db")
        .arg(db_path)
        .env(
            crate::daemon::SPAWN_LOCK_PPID_ENV,
            std::process::id().to_string(),
        );
    cmd.stdin(Stdio::null())
        .stdout(stdout_stdio)
        .stderr(stderr_stdio);

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: `detach_session` invokes `setsid`, which is async-signal-safe per POSIX.1-2008.
        unsafe {
            cmd.pre_exec(crate::daemon_ctl::detach_session);
        }
    }

    let mut child = spawn_with_etxtbsy_retry(&mut cmd)?;
    let deadline = Instant::now() + ready_timeout;
    loop {
        if crate::daemon_ctl::is_live_non_symlink_socket(socket_path) {
            let _ = std::thread::Builder::new()
                .name("grein-daemon-reaper".to_string())
                .spawn(move || {
                    let _ = child.wait();
                });
            return Ok(());
        }
        if let Some(status) = child.try_wait()? {
            if crate::daemon_ctl::is_live_non_symlink_socket(socket_path) {
                return Ok(());
            }
            let tail = read_log_tail(log_path);
            let detail = if tail.is_empty() {
                String::new()
            } else {
                format!(": {tail}")
            };
            return Err(io::Error::other(format!(
                "background daemon exited with {status}{detail}"
            )));
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let tail = read_log_tail(log_path);
            let detail = if tail.is_empty() {
                String::new()
            } else {
                format!(": {tail}")
            };
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!(
                    "timed out waiting for background daemon socket {}{detail}",
                    socket_path.display()
                ),
            ));
        }
        std::thread::sleep(SPAWN_POLL_INTERVAL);
    }
}

pub(crate) fn migrate_legacy_workspaces_into_global_db(storage: &SqliteStorage, cwd: &Path) {
    let anchor = crate::daemon::resolve_workspace_anchor(cwd);
    let legacy_key = WorkspaceKey::from_anchor(&anchor).dir_name();
    let anchor_str = anchor.to_string_lossy();

    let legacy_db = workspace_db_path(&anchor);
    if let Err(err) =
        storage.migrate_legacy_workspace_db(&legacy_db, Some(&anchor_str), &legacy_key)
    {
        tracing::warn!(
            path = %legacy_db.display(),
            error = %err,
            "legacy workspace db migration failed"
        );
    }

    let dotgrein_db = anchor.join(".grein").join("session.db");
    if dotgrein_db.is_file() {
        let dotgrein_key = format!("dotgrein:{legacy_key}");
        if let Err(err) =
            storage.migrate_legacy_workspace_db(&dotgrein_db, Some(&anchor_str), &dotgrein_key)
        {
            tracing::warn!(
                path = %dotgrein_db.display(),
                error = %err,
                "legacy .grein db migration failed"
            );
        }
    }

    let workspaces_dir = legacy_workspaces_dir();
    if let Err(err) = storage.migrate_discoverable_legacy_workspaces(&workspaces_dir) {
        tracing::warn!(
            path = %workspaces_dir.display(),
            error = %err,
            "discoverable legacy workspaces migration failed"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use grein_core::model::{Anchor, AnchorId, AuthorRole, ConversationNode, NodeId};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;

    #[test]
    fn spawn_lock_path_uses_socket_stem() {
        let sock = Path::new("/tmp/grein-run/daemon.sock");
        assert_eq!(
            spawn_lock_path_for_socket(sock),
            PathBuf::from("/tmp/grein-run/daemon.spawn.lock")
        );
    }

    #[test]
    fn fast_probe_returns_ok_when_socket_already_accepts_connections() {
        let temp = tempfile::tempdir().expect("tempdir");
        let socket_path = temp.path().join("daemon.sock");
        let _listener = UnixListener::bind(&socket_path).expect("bind socket");

        ensure_background_daemon_running_with_exe(
            Path::new("/nonexistent/grein-bin"),
            &socket_path,
            &temp.path().join("session.db"),
            &temp.path().join("daemon.log"),
        )
        .expect("fast probe must succeed without spawning");
    }

    #[test]
    fn early_exit_surfaces_log_tail_and_releases_spawn_lock() {
        let temp = tempfile::tempdir().expect("tempdir");
        let socket_path = temp.path().join("daemon.sock");
        let db_path = temp.path().join("session.db");
        let log_path = temp.path().join("daemon.log");
        let lock_path = spawn_lock_path_for_socket(&socket_path);

        // Stale lock with a dead PID must be cleaned up automatically.
        fs::write(&lock_path, "999999999\n").expect("write stale lock");

        let script = temp.path().join("fail_daemon.sh");
        crate::test_env::write_executable_script(
            &script,
            "#!/bin/sh\necho 'simulated boot failure' >&2\nexit 1\n",
        );

        let err =
            ensure_background_daemon_running_with_exe(&script, &socket_path, &db_path, &log_path)
                .expect_err("early exit must error");

        let msg = err.to_string();
        assert!(
            msg.contains("simulated boot failure"),
            "unexpected error: {msg}"
        );
        let probe = open_spawn_lock_file(&lock_path).expect("reopen persistent lock");
        assert!(
            try_flock_exclusive(&probe).expect("flock probe"),
            "advisory flock must be released after failure"
        );
    }

    #[test]
    fn advisory_flock_serializes_concurrent_spawners_and_returns_ready_when_socket_binds() {
        let temp = tempfile::tempdir().expect("tempdir");
        let socket_path = temp.path().join("daemon.sock");
        let db_path = temp.path().join("session.db");
        let log_path = temp.path().join("daemon.log");
        let lock_path = spawn_lock_path_for_socket(&socket_path);

        let held_file = open_spawn_lock_file(&lock_path).expect("open lock");
        assert!(try_flock_exclusive(&held_file).expect("acquire initial flock"));
        let lock_mode = fs::symlink_metadata(&lock_path)
            .expect("lock meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(lock_mode, 0o600);

        let fail_script = temp.path().join("should_not_run.sh");
        crate::test_env::write_executable_script(&fail_script, "#!/bin/sh\nexit 42\n");

        let sock_clone = socket_path.clone();
        let db_clone = db_path.clone();
        let log_clone = log_path.clone();
        let script_clone = fail_script.clone();
        let waiter = std::thread::spawn(move || {
            ensure_background_daemon_running_with_exe(
                &script_clone,
                &sock_clone,
                &db_clone,
                &log_clone,
            )
        });

        std::thread::sleep(Duration::from_millis(60));
        assert!(
            !waiter.is_finished(),
            "second caller must wait while advisory flock is held"
        );

        let _listener = UnixListener::bind(&socket_path).expect("bind socket");
        drop(held_file);

        waiter
            .join()
            .expect("join waiter")
            .expect("waiter must see DaemonReady once socket binds");
    }

    #[test]
    fn spawn_lock_and_socket_reject_symlinks() {
        let temp = tempfile::tempdir().expect("tempdir");
        let socket_path = temp.path().join("daemon.sock");
        let db_path = temp.path().join("session.db");
        let log_path = temp.path().join("daemon.log");
        let lock_path = spawn_lock_path_for_socket(&socket_path);
        let secret = temp.path().join("secret.txt");
        fs::write(&secret, "untouched\n").expect("write secret");

        std::os::unix::fs::symlink(&secret, &lock_path).expect("symlink lock");
        let err = ensure_background_daemon_running_with_exe(
            Path::new("/nonexistent/grein"),
            &socket_path,
            &db_path,
            &log_path,
        )
        .expect_err("symlink spawn lock must be rejected");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read_to_string(&secret).unwrap(), "untouched\n");

        let _ = fs::remove_file(&lock_path);
        std::os::unix::fs::symlink(&secret, &socket_path).expect("symlink socket");
        let sock_err = ensure_background_daemon_running_with_exe(
            Path::new("/nonexistent/grein"),
            &socket_path,
            &db_path,
            &log_path,
        )
        .expect_err("symlink socket must be rejected");
        assert_eq!(sock_err.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn detached_spawn_passes_expected_flags_creates_new_session_and_polls_until_ready() {
        let temp = tempfile::tempdir().expect("tempdir");
        let socket_path = temp.path().join("daemon.sock");
        let db_path = temp.path().join("session.db");
        let log_path = temp.path().join("daemon.log");
        let info_path = temp.path().join("spawn_info.txt");

        let script = temp.path().join("ok_daemon.sh");
        let body = format!(
            "#!/bin/sh\nprintf '%s\\n%s\\n' \"$$\" \"$*\" > \"{}\"\nsleep 5\n",
            info_path.display()
        );
        crate::test_env::write_executable_script(&script, &body);

        let sock_for_thread = socket_path.clone();
        let info_for_thread = info_path.clone();
        let binder = std::thread::spawn(move || {
            for _ in 0..200 {
                if info_for_thread.exists() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            UnixListener::bind(&sock_for_thread).expect("bind simulated daemon socket")
        });

        ensure_background_daemon_running_with_exe(&script, &socket_path, &db_path, &log_path)
            .expect("spawn must succeed once socket accepts connections");

        let _listener = binder.join().expect("binder thread");
        let recorded = fs::read_to_string(&info_path).expect("read spawn info");
        let mut lines = recorded.lines();
        let child_pid: u32 = lines
            .next()
            .expect("child pid line")
            .trim()
            .parse()
            .expect("valid child pid");
        let recorded_args = lines.next().expect("recorded args line");
        assert!(recorded_args.contains("daemon start --socket"));
        assert!(recorded_args.contains(socket_path.to_string_lossy().as_ref()));
        assert!(recorded_args.contains(db_path.to_string_lossy().as_ref()));
        assert!(!recorded_args.contains("--agent"));
        let probe = open_spawn_lock_file(&spawn_lock_path_for_socket(&socket_path))
            .expect("reopen persistent lock");
        assert!(try_flock_exclusive(&probe).expect("flock released after ready"));

        let _ = crate::daemon_ctl::terminate_pid(child_pid);
    }

    #[test]
    fn migrate_legacy_workspaces_backfills_cwd_handles_dotgrein_and_ignores_corrupt_files() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _xdg = crate::test_env::isolate_xdg_blocking(temp.path());

        let workspace_a = temp.path().join("proj-alpha");
        let workspace_b = temp.path().join("proj-beta");
        fs::create_dir_all(&workspace_a).expect("mkdir a");
        fs::create_dir_all(&workspace_b).expect("mkdir b");
        let canon_a = fs::canonicalize(&workspace_a).expect("canon a");

        let legacy_a_db = workspace_db_path(&canon_a);
        fs::create_dir_all(legacy_a_db.parent().unwrap()).expect("mkdir legacy_a");
        let legacy_a = SqliteStorage::open(&legacy_a_db).expect("open legacy a");
        let root_a = ConversationNode::new(
            NodeId::new(),
            None::<NodeId>,
            AuthorRole::User,
            "a-msg".into(),
        );
        legacy_a.insert_node(&root_a).expect("insert a node");
        let anchor_a_id = AnchorId::new();
        legacy_a
            .insert_anchor(
                &anchor_a_id,
                &Anchor {
                    level: 1,
                    title: "Main".into(),
                    slug: "main".into(),
                    line_number: 1,
                },
            )
            .expect("insert a anchor");
        let tid_a = legacy_a
            .create_thread_with_title(root_a.id, anchor_a_id, "Main")
            .expect("create legacy thread a");
        drop(legacy_a);

        let dotgrein_db = canon_a.join(".grein").join("session.db");
        fs::create_dir_all(dotgrein_db.parent().unwrap()).expect("mkdir dotgrein");
        let dotgrein = SqliteStorage::open(&dotgrein_db).expect("open dotgrein");
        let root_d = ConversationNode::new(
            NodeId::new(),
            None::<NodeId>,
            AuthorRole::User,
            "d-msg".into(),
        );
        dotgrein.insert_node(&root_d).expect("insert d node");
        let anchor_d_id = AnchorId::new();
        dotgrein
            .insert_anchor(
                &anchor_d_id,
                &Anchor {
                    level: 1,
                    title: "Main".into(),
                    slug: "main".into(),
                    line_number: 1,
                },
            )
            .expect("insert d anchor");
        let tid_dot = dotgrein
            .create_thread_with_title(root_d.id, anchor_d_id, "Main")
            .expect("create dotgrein thread");
        drop(dotgrein);

        let corrupt_db = legacy_workspaces_dir()
            .join("corrupt-0123456789abcdef")
            .join("session.db");
        fs::create_dir_all(corrupt_db.parent().unwrap()).expect("mkdir corrupt");
        fs::write(&corrupt_db, b"not a sqlite database").expect("write corrupt");

        let global_storage =
            SqliteStorage::open(grein_core::paths::global_session_db_path()).expect("open global");
        migrate_legacy_workspaces_into_global_db(&global_storage, &workspace_a);
        // Second call must be idempotent.
        migrate_legacy_workspaces_into_global_db(&global_storage, &workspace_a);

        let threads = global_storage
            .list_threads()
            .expect("list migrated threads");
        let t_a = threads
            .iter()
            .find(|t| t.id == tid_a)
            .expect("t-a migrated");
        assert_eq!(t_a.cwd.as_deref(), Some(canon_a.to_string_lossy().as_ref()));
        assert_eq!(
            t_a.workspace_root.as_deref(),
            Some(canon_a.to_string_lossy().as_ref())
        );
        assert!(threads.iter().any(|t| t.id == tid_dot));
    }

    #[test]
    fn spawn_timeout_kills_and_reaps_child_process() {
        let temp = tempfile::tempdir().expect("tempdir");
        let socket_path = temp.path().join("never_binds.sock");
        let db_path = temp.path().join("session.db");
        let log_path = temp.path().join("daemon.log");
        let pid_file = temp.path().join("child.pid");

        let script = temp.path().join("hang_daemon.sh");
        let body = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$$\" > \"{}\"\nsleep 30\n",
            pid_file.display()
        );
        crate::test_env::write_executable_script(&script, &body);

        let err = ensure_background_daemon_running_with_timeout(
            &script,
            &socket_path,
            &db_path,
            &log_path,
            Duration::from_millis(200),
        )
        .expect_err("spawn that never binds must time out");
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);

        if let Ok(raw) = fs::read_to_string(&pid_file) {
            if let Ok(child_pid) = raw.trim().parse::<u32>() {
                assert!(
                    !crate::daemon_ctl::is_pid_alive(child_pid),
                    "timed-out daemon child pid {child_pid} must be killed and reaped"
                );
            }
        }
    }

    #[test]
    fn read_log_tail_seeks_and_bounds_large_log_files() {
        let temp = tempfile::tempdir().expect("tempdir");
        let log_path = temp.path().join("daemon.log");
        let mut content = String::new();
        for i in 0..500 {
            content.push_str(&format!("line-{i:04}: {}\n", "x".repeat(40)));
        }
        content.push_str("final-boot-marker\n");
        fs::write(&log_path, &content).expect("write large log");

        let tail = read_log_tail(&log_path);
        assert!(tail.contains("final-boot-marker"));
        assert!(!tail.contains("line-0000"));
        assert!(tail.len() <= LOG_TAIL_MAX_BYTES);
    }

    #[cfg(unix)]
    #[test]
    fn read_log_tail_rejects_symlink() {
        let temp = tempfile::tempdir().expect("tempdir");
        let target = temp.path().join("real.log");
        fs::write(&target, "secret-log-line\n").expect("write target");
        let link = temp.path().join("link.log");
        std::os::unix::fs::symlink(&target, &link).expect("symlink");

        assert_eq!(read_log_tail(&link), "");
    }
}
