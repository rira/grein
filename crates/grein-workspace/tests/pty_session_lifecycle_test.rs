mod common;

use std::time::{Duration, Instant};

use common::UpdateSignal;
#[cfg(target_os = "linux")]
use grein_workspace::pty_session::live_process_cwd;
use grein_workspace::pty_session::InteractivePtySession;

#[test]
fn test_drop_kills_process_group_and_reaps_cleanly() {
    let dir = tempfile::tempdir().expect("tempdir");
    let signal = UpdateSignal::new();
    let session =
        InteractivePtySession::spawn(dir.path(), 24, 120, Some("/bin/sh"), signal.callback())
            .expect("spawn pty session");

    let pid = session.child_pid();
    session
        .write_bytes(b"printf '\\nSLEEP_GROUP_%s\\n' ACTIVE && sleep 60\n")
        .expect("start long sleep");
    signal.wait_for(&session, Duration::from_secs(5), |s| {
        s.plain_text()
            .lines()
            .any(|line| line.trim() == "SLEEP_GROUP_ACTIVE")
    });
    std::thread::sleep(Duration::from_millis(50));

    drop(session);

    let pid_i32 = pid as libc::pid_t;
    let rc_pid = unsafe { libc::kill(pid_i32, 0) };
    let err_pid = std::io::Error::last_os_error();
    assert_eq!(rc_pid, -1, "child PID {pid_i32} must be reaped on drop");
    assert_eq!(err_pid.raw_os_error(), Some(libc::ESRCH));

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let rc_pgid = unsafe { libc::kill(-pid_i32, 0) };
        if rc_pgid == -1 {
            let err_pgid = std::io::Error::last_os_error();
            assert_eq!(err_pgid.raw_os_error(), Some(libc::ESRCH));
            break;
        }
        assert!(
            Instant::now() < deadline,
            "process group -{pid_i32} still has live processes after Drop"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn test_live_process_cwd_reads_proc_and_handles_missing_pid() {
    let current = std::fs::canonicalize(std::env::current_dir().expect("current_dir"))
        .expect("canonicalize current_dir");
    let live = live_process_cwd(std::process::id()).expect("live_process_cwd for self");
    assert_eq!(std::fs::canonicalize(live).expect("canon live"), current);
    assert_eq!(live_process_cwd(u32::MAX), None);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn test_poll_os_cwd_fallback_detects_cd_without_osc7() {
    let dir1 = tempfile::tempdir().expect("tempdir 1");
    let dir2 = tempfile::tempdir().expect("tempdir 2");
    let canon_dir2 = std::fs::canonicalize(dir2.path())
        .expect("canonicalize dir2")
        .to_string_lossy()
        .into_owned();

    let signal = UpdateSignal::new();
    let session =
        InteractivePtySession::spawn(dir1.path(), 24, 160, Some("/bin/sh"), signal.callback())
            .expect("spawn pty session");

    assert_eq!(session.snapshot().cwd, None);
    assert_eq!(session.poll_os_cwd(), None);

    let cd_cmd = format!(
        "cd '{}' && printf '\\nCD_DONE_OK\\n'\n",
        dir2.path().display()
    );
    session.write_bytes(cd_cmd.as_bytes()).expect("write cd");
    signal.wait_for(&session, Duration::from_secs(5), |s| {
        s.plain_text()
            .lines()
            .any(|line| line.trim() == "CD_DONE_OK")
    });

    assert_eq!(
        session.snapshot().cwd,
        None,
        "snapshot().cwd should still be None without OSC 7 before poll_os_cwd"
    );

    let deadline = Instant::now() + Duration::from_secs(5);
    let polled = loop {
        if let Some(cwd) = session.poll_os_cwd() {
            break cwd;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for poll_os_cwd to detect cd to {canon_dir2}"
        );
        std::thread::sleep(Duration::from_millis(20));
    };

    assert_eq!(polled, canon_dir2);
    assert_eq!(session.snapshot().cwd.as_deref(), Some(canon_dir2.as_str()));
    assert_eq!(session.poll_os_cwd(), None);

    session.write_bytes(b"exit 0\n").expect("exit shell");
    signal.wait_for(&session, Duration::from_secs(5), |s| s.exited);
    assert_eq!(session.poll_os_cwd(), None);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn test_poll_os_cwd_preserves_osc7_until_actual_cd() {
    let dir1 = tempfile::tempdir().expect("tempdir 1");
    let dir2 = tempfile::tempdir().expect("tempdir 2");
    let canon_dir2 = std::fs::canonicalize(dir2.path())
        .expect("canonicalize dir2")
        .to_string_lossy()
        .into_owned();

    let signal = UpdateSignal::new();
    let session =
        InteractivePtySession::spawn(dir1.path(), 24, 160, Some("/bin/sh"), signal.callback())
            .expect("spawn pty session");

    session
        .write_bytes(b"printf '\\033]7;file:///tmp/osc7-virtual\\007\\n'\n")
        .expect("emit osc7");
    signal.wait_for(&session, Duration::from_secs(5), |s| {
        s.cwd.as_deref() == Some("/tmp/osc7-virtual")
    });
    assert_eq!(session.poll_os_cwd(), None);
    assert_eq!(session.snapshot().cwd.as_deref(), Some("/tmp/osc7-virtual"));

    let cd_cmd = format!("cd '{}' && printf '\\nREAL_CD\\n'\n", dir2.path().display());
    session.write_bytes(cd_cmd.as_bytes()).expect("write cd");
    signal.wait_for(&session, Duration::from_secs(5), |s| {
        s.plain_text().lines().any(|line| line.trim() == "REAL_CD")
    });

    let deadline = Instant::now() + Duration::from_secs(5);
    let polled = loop {
        if let Some(cwd) = session.poll_os_cwd() {
            break cwd;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for poll_os_cwd"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(polled, canon_dir2);
    assert_eq!(session.snapshot().cwd.as_deref(), Some(canon_dir2.as_str()));
}

#[cfg(unix)]
#[test]
fn test_drop_kills_orphaned_grandchild_after_shell_exit() {
    let dir = tempfile::tempdir().expect("tempdir");
    let signal = UpdateSignal::new();
    let session =
        InteractivePtySession::spawn(dir.path(), 24, 120, Some("/bin/sh"), signal.callback())
            .expect("spawn pty session");

    session
        .write_bytes(
            b"set +m; trap '' HUP; sleep 30 >/dev/null 2>&1 & pid=$! ; printf '\\nGC_PID=%s\\n' \"$pid\"; exit 0\n",
        )
        .expect("spawn grandchild in process group and exit shell");

    let snap = signal.wait_for(&session, Duration::from_secs(5), |s| {
        s.exited
            && s.plain_text().lines().any(|line| {
                line.trim().strip_prefix("GC_PID=").is_some_and(|rest| {
                    !rest.trim().is_empty() && rest.trim().chars().all(|c| c.is_ascii_digit())
                })
            })
    });
    let gc_pid: libc::pid_t = snap
        .plain_text()
        .lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix("GC_PID=")
                .and_then(|rest| rest.trim().parse().ok())
        })
        .expect("GC_PID printed in PTY output");
    assert!(gc_pid > 0, "expected positive grandchild pid, got {gc_pid}");
    assert_eq!(
        snap.exit_code,
        Some(0),
        "pre-reap orphan cleanup must preserve the shell leader exit code"
    );

    drop(session);

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let rc = unsafe { libc::kill(gc_pid, 0) };
        if rc == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
            break;
        }
        if Instant::now() >= deadline {
            unsafe {
                libc::kill(gc_pid, libc::SIGKILL);
            }
            panic!("orphaned grandchild {gc_pid} survived Drop after shell exit");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(unix)]
#[test]
fn test_drop_kills_sighup_immune_grandchild_holding_slave_open() {
    let dir = tempfile::tempdir().expect("tempdir");
    let signal = UpdateSignal::new();
    let session =
        InteractivePtySession::spawn(dir.path(), 24, 120, Some("/bin/sh"), signal.callback())
            .expect("spawn pty session");

    session
        .write_bytes(
            b"set +m; trap '' HUP; sleep 30 & pid=$! ; printf '\\nGC_PID=%s\\n' \"$pid\"; exit 0\n",
        )
        .expect("spawn grandchild keeping slave fd open and exit shell");

    let snap = signal.wait_for(&session, Duration::from_secs(5), |s| {
        s.exited
            && s.plain_text().lines().any(|line| {
                line.trim().strip_prefix("GC_PID=").is_some_and(|rest| {
                    !rest.trim().is_empty() && rest.trim().chars().all(|c| c.is_ascii_digit())
                })
            })
    });
    let gc_pid: libc::pid_t = snap
        .plain_text()
        .lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix("GC_PID=")
                .and_then(|rest| rest.trim().parse().ok())
        })
        .expect("GC_PID printed in PTY output");
    assert!(gc_pid > 0, "expected positive grandchild pid, got {gc_pid}");
    assert_eq!(
        snap.exit_code,
        Some(0),
        "exited_status_nowait must surface exit code 0 before Drop"
    );
    // Linux keeps slave PTY open while a grandchild holds it; macOS raises POLLHUP on session-leader exit
    // and reap_child_on_eof may already kill the orphan process group before Drop runs.
    #[cfg(target_os = "linux")]
    assert_eq!(
        unsafe { libc::kill(gc_pid, 0) },
        0,
        "grandchild holding slave fd open must stay alive before Drop"
    );

    drop(session);

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let rc = unsafe { libc::kill(gc_pid, 0) };
        if rc == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
            break;
        }
        if Instant::now() >= deadline {
            unsafe {
                libc::kill(gc_pid, libc::SIGKILL);
            }
            panic!("SIGHUP-immune grandchild {gc_pid} holding slave open survived Drop");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
