use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use grein_core::paths::{legacy_workspaces_dir, workspace_db_path, WorkspaceKey};
use grein_core::storage::sqlite::SqliteStorage;

const SPAWN_POLL_INTERVAL: Duration = Duration::from_millis(15);
const SPAWN_READY_TIMEOUT: Duration = Duration::from_secs(3);
const LOCK_WAIT_TIMEOUT: Duration = Duration::from_secs(5);
const STALE_LOCK_MAX_AGE: Duration = Duration::from_secs(5);
const LOG_TAIL_MAX_BYTES: usize = 2048;

#[cfg(unix)]
extern "C" {
    fn setsid() -> std::ffi::c_int;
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

struct SpawnLockGuard {
    path: PathBuf,
}

impl Drop for SpawnLockGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

enum LockOutcome {
    Acquired(SpawnLockGuard),
    DaemonReady,
}

fn is_lock_stale(lock_path: &Path) -> bool {
    if let Some(pid) = crate::daemon_ctl::read_pid_file(lock_path) {
        if pid != std::process::id() && !crate::daemon_ctl::is_pid_alive(pid) {
            return true;
        }
    }
    fs::metadata(lock_path)
        .and_then(|m| m.modified())
        .and_then(|mtime| SystemTime::now().duration_since(mtime).map_err(io::Error::other))
        .is_ok_and(|age| age > STALE_LOCK_MAX_AGE)
}

fn try_create_lock_atomically(lock_path: &Path) -> io::Result<bool> {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp_path = lock_path.with_extension(format!("lock.{}.{}.tmp", std::process::id(), unique));
    {
        let mut tmp = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        writeln!(tmp, "{}", std::process::id())?;
    }
    let link_res = fs::hard_link(&tmp_path, lock_path);
    let _ = fs::remove_file(&tmp_path);
    match link_res {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(err) => Err(err),
    }
}

fn acquire_spawn_lock(socket_path: &Path, lock_path: &Path) -> io::Result<LockOutcome> {
    let deadline = Instant::now() + LOCK_WAIT_TIMEOUT;
    loop {
        if UnixStream::connect(socket_path).is_ok() {
            return Ok(LockOutcome::DaemonReady);
        }
        if try_create_lock_atomically(lock_path)? {
            return Ok(LockOutcome::Acquired(SpawnLockGuard {
                path: lock_path.to_path_buf(),
            }));
        }
        if is_lock_stale(lock_path) {
            let _ = fs::remove_file(lock_path);
            continue;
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
    }
    match opts.open(log_path) {
        Ok(file) => match file.try_clone() {
            Ok(err_file) => (Stdio::from(file), Stdio::from(err_file)),
            Err(_) => (Stdio::from(file), Stdio::null()),
        },
        Err(_) => (Stdio::null(), Stdio::null()),
    }
}

fn read_log_tail(log_path: &Path) -> String {
    let Ok(mut file) = File::open(log_path) else {
        return String::new();
    };
    let mut buf = Vec::new();
    if file.read_to_end(&mut buf).is_err() {
        return String::new();
    }
    let start = buf.len().saturating_sub(LOG_TAIL_MAX_BYTES);
    let text = String::from_utf8_lossy(&buf[start..]);
    let lines: Vec<&str> = text.lines().collect();
    let tail_start = lines.len().saturating_sub(20);
    lines[tail_start..].join("\n").trim().to_string()
}

pub fn ensure_background_daemon_running(
    socket_path: &Path,
    db_path: &Path,
    agent: Option<&str>,
    log_path: &Path,
) -> io::Result<()> {
    if UnixStream::connect(socket_path).is_ok() {
        return Ok(());
    }
    let exe = std::env::current_exe()?;
    ensure_background_daemon_running_with_exe(&exe, socket_path, db_path, agent, log_path)
}

pub(crate) fn ensure_background_daemon_running_with_exe(
    exe: &Path,
    socket_path: &Path,
    db_path: &Path,
    agent: Option<&str>,
    log_path: &Path,
) -> io::Result<()> {
    if UnixStream::connect(socket_path).is_ok() {
        return Ok(());
    }
    if let Some(parent) = socket_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }

    let lock_path = spawn_lock_path_for_socket(socket_path);
    let _guard = match acquire_spawn_lock(socket_path, &lock_path)? {
        LockOutcome::DaemonReady => return Ok(()),
        LockOutcome::Acquired(guard) => guard,
    };

    if UnixStream::connect(socket_path).is_ok() {
        return Ok(());
    }

    let (stdout_stdio, stderr_stdio) = open_log_stdio(log_path);
    let mut cmd = Command::new(exe);
    cmd.args(["daemon", "start", "--socket"])
        .arg(socket_path)
        .arg("--db")
        .arg(db_path);
    if agent.is_some() {
        cmd.arg("--agent");
    }
    cmd.stdin(Stdio::null())
        .stdout(stdout_stdio)
        .stderr(stderr_stdio);

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: `setsid` is async-signal-safe per POSIX.1-2008 and detaches the
        // spawned daemon into a new session without a controlling terminal.
        unsafe {
            cmd.pre_exec(|| {
                if setsid() == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }

    let mut child = cmd.spawn()?;
    let deadline = Instant::now() + SPAWN_READY_TIMEOUT;
    loop {
        if UnixStream::connect(socket_path).is_ok() {
            return Ok(());
        }
        if let Some(status) = child.try_wait()? {
            if UnixStream::connect(socket_path).is_ok() {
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
    if let Err(err) = storage.migrate_legacy_workspace_db(&legacy_db, Some(&anchor_str), &legacy_key)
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
            None,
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
        fs::write(&script, "#!/bin/sh\necho 'simulated boot failure' >&2\nexit 1\n")
            .expect("write script");
        fs::set_permissions(&script, PermissionsExt::from_mode(0o755)).expect("chmod");

        let err = ensure_background_daemon_running_with_exe(
            &script,
            &socket_path,
            &db_path,
            Some("agent"),
            &log_path,
        )
        .expect_err("early exit must error");

        let msg = err.to_string();
        assert!(msg.contains("simulated boot failure"), "unexpected error: {msg}");
        assert!(!lock_path.exists(), "spawn lock must be removed after failure");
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
        fs::write(&script, body).expect("write ok script");
        fs::set_permissions(&script, PermissionsExt::from_mode(0o755)).expect("chmod");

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

        ensure_background_daemon_running_with_exe(
            &script,
            &socket_path,
            &db_path,
            Some("agent"),
            &log_path,
        )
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
        assert!(recorded_args.contains(&socket_path.to_string_lossy().as_ref()));
        assert!(recorded_args.contains(&db_path.to_string_lossy().as_ref()));
        assert!(recorded_args.contains("--agent"));
        assert!(!spawn_lock_path_for_socket(&socket_path).exists());

        let _ = Command::new("kill")
            .args(["-TERM", &child_pid.to_string()])
            .status();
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
        let root_a = ConversationNode::new(NodeId::new(), None::<NodeId>, AuthorRole::User, "a-msg".into());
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
        let root_d = ConversationNode::new(NodeId::new(), None::<NodeId>, AuthorRole::User, "d-msg".into());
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

        let corrupt_db = legacy_workspaces_dir().join("corrupt-0123456789abcdef").join("session.db");
        fs::create_dir_all(corrupt_db.parent().unwrap()).expect("mkdir corrupt");
        fs::write(&corrupt_db, b"not a sqlite database").expect("write corrupt");

        let global_storage =
            SqliteStorage::open(grein_core::paths::global_session_db_path()).expect("open global");
        migrate_legacy_workspaces_into_global_db(&global_storage, &workspace_a);
        // Second call must be idempotent.
        migrate_legacy_workspaces_into_global_db(&global_storage, &workspace_a);

        let threads = global_storage.list_threads().expect("list migrated threads");
        let t_a = threads.iter().find(|t| t.id == tid_a).expect("t-a migrated");
        assert_eq!(t_a.cwd.as_deref(), Some(canon_a.to_string_lossy().as_ref()));
        assert_eq!(
            t_a.workspace_root.as_deref(),
            Some(canon_a.to_string_lossy().as_ref())
        );
        assert!(threads.iter().any(|t| t.id == tid_dot));
    }
}
