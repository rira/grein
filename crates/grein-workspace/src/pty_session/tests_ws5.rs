use super::scanner::{ScannerEvent, TerminalScanner};
#[cfg(unix)]
use super::unix::{open_pty_pair, send_signal_to_process_group, set_nonblocking, ChildProcess};
#[cfg(unix)]
use super::*;

#[test]
fn test_scanner_utf8_non_continuation_fallback_never_panics() {
    let mut scanner = TerminalScanner::default();

    assert_eq!(scanner.feed_byte(0xc3), None);
    assert_eq!(scanner.feed_byte(b'A'), None);

    assert_eq!(scanner.feed_byte(0xe2), None);
    assert_eq!(scanner.feed_byte(0x1b), None);
    assert_eq!(scanner.feed_byte(b'c'), Some(ScannerEvent::Reset));

    assert_eq!(scanner.feed_byte(0xc3), None);
    assert_eq!(scanner.feed_byte(0xe2), None);
    assert_eq!(scanner.feed_byte(0x82), None);
    assert_eq!(scanner.feed_byte(0xac), None);
    let mut events = Vec::new();
    for &b in b"\x1b[5n" {
        if let Some(ev) = scanner.feed_byte(b) {
            events.push(ev);
        }
    }
    assert_eq!(events, vec![ScannerEvent::DeviceStatus]);

    assert_eq!(scanner.feed_byte(0xf0), None);
    assert_eq!(scanner.feed_byte(0x9f), None);
    assert_eq!(scanner.feed_byte(0xc2), None);
    assert_eq!(scanner.feed_byte(0xa0), None);
    events.clear();
    for &b in b"\x1b[6n" {
        if let Some(ev) = scanner.feed_byte(b) {
            events.push(ev);
        }
    }
    assert_eq!(events, vec![ScannerEvent::CursorPosition]);
}

#[cfg(unix)]
#[test]
fn test_pid_le_one_guards_reject_init_zero_and_negative() {
    assert!(!should_signal_pgid(0, false, None));
    assert!(!should_signal_pgid(1, false, Some(1)));
    assert!(!should_signal_pgid(-42, false, None));
    assert!(!process_group_alive(0));
    assert!(!process_group_alive(1));
    assert!(!process_group_alive(-42));

    send_signal_to_process_group(0, 0);
    send_signal_to_process_group(1, 0);
    send_signal_to_process_group(-1, 0);
    signal_process_group_only(0, 0);
    signal_process_group_only(1, 0);
    signal_process_group_only(-1, 0);

    let mut invalid_child = ChildProcess {
        pid: 0,
        reaped: false,
        exit_code: None,
    };
    assert_eq!(invalid_child.try_wait(), None);
}

#[cfg(unix)]
#[test]
fn test_drop_signal_targets_never_signal_reaped_pid_without_matching_fg() {
    assert!(should_signal_pgid(1234, false, None));
    assert!(!should_signal_pgid(1234, true, None));
    assert!(!should_signal_pgid(1234, true, Some(5678)));
    assert!(should_signal_pgid(1234, true, Some(1234)));

    assert_eq!(
        collect_drop_signal_targets(1234, false, Some(1234)),
        vec![DropSignalTarget {
            pgid: 1234,
            include_leader: true,
        }]
    );
    assert_eq!(
        collect_drop_signal_targets(1234, false, Some(5678)),
        vec![
            DropSignalTarget {
                pgid: 1234,
                include_leader: true,
            },
            DropSignalTarget {
                pgid: 5678,
                include_leader: false,
            },
        ]
    );
    assert!(collect_drop_signal_targets(1234, true, None).is_empty());
    assert_eq!(
        collect_drop_signal_targets(1234, true, Some(5678)),
        vec![DropSignalTarget {
            pgid: 5678,
            include_leader: false,
        }]
    );
    assert_eq!(
        collect_drop_signal_targets(1234, true, Some(1234)),
        vec![DropSignalTarget {
            pgid: 1234,
            include_leader: false,
        }]
    );
    assert_eq!(
        collect_drop_signal_targets(1, false, Some(5678)),
        vec![DropSignalTarget {
            pgid: 5678,
            include_leader: false,
        }]
    );
}

#[cfg(unix)]
#[test]
fn test_resize_synchronizes_kernel_winsize_and_vt_state_under_lock() {
    let temp = tempfile::tempdir().expect("tempdir");
    let session =
        InteractivePtySession::spawn(temp.path(), 24, 80, Some("/bin/sh"), Arc::new(|| {}))
            .expect("spawn sh");
    session
        .write_bytes(b"exec sleep 30\n")
        .expect("keep slave alive");

    let get_winsize = |fd: libc::c_int| -> (u16, u16) {
        let mut ws = libc::winsize {
            ws_row: 0,
            ws_col: 0,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: `fd` is a live PTY master FD and `&mut ws` points to initialized writable
        // `libc::winsize` storage for `TIOCGWINSZ`.
        #[allow(clippy::unnecessary_cast)]
        let rc = unsafe { libc::ioctl(fd, libc::TIOCGWINSZ as _, &mut ws) };
        assert_eq!(rc, 0, "TIOCGWINSZ failed: {}", io::Error::last_os_error());
        (ws.ws_row, ws.ws_col)
    };

    session.resize(15, 55).expect("resize 15x55");
    assert_eq!(get_winsize(session.master.as_raw_fd()), (15, 55));
    let snap = session.snapshot();
    assert_eq!((snap.rows, snap.cols), (15, 55));

    let state_guard = session.state.lock().unwrap_or_else(PoisonError::into_inner);
    thread::scope(|scope| {
        let resize_thread = scope.spawn(|| {
            session.resize(20, 60).expect("resize 20x60");
        });
        thread::sleep(Duration::from_millis(30));
        assert_eq!(get_winsize(session.master.as_raw_fd()), (15, 55));
        drop(state_guard);
        resize_thread.join().expect("join resize thread");
    });
    assert_eq!(get_winsize(session.master.as_raw_fd()), (20, 60));
    let snap = session.snapshot();
    assert_eq!((snap.rows, snap.cols), (20, 60));

    session.resize(1, 1).expect("resize clamped");
    assert_eq!(
        get_winsize(session.master.as_raw_fd()),
        (MIN_PTY_ROWS, MIN_PTY_COLS)
    );
    let snap = session.snapshot();
    assert_eq!((snap.rows, snap.cols), (MIN_PTY_ROWS, MIN_PTY_COLS));
}

#[cfg(unix)]
#[test]
fn test_reader_reply_try_write_does_not_block_when_write_lock_contended() {
    use std::sync::atomic::AtomicUsize;

    use super::reader::{drain_pending_replies, process_pty_chunk, SyncOutputState};
    use super::scanner::TerminalScanner;
    use std::collections::VecDeque;

    let (master, slave) = open_pty_pair(24, 80).expect("open pty pair");
    set_nonblocking(master.as_raw_fd()).expect("master nonblocking");
    set_nonblocking(slave.as_raw_fd()).expect("slave nonblocking");
    {
        let mut termios = std::mem::MaybeUninit::<libc::termios>::uninit();
        // SAFETY: `slave` is a live owned PTY slave FD and `termios.as_mut_ptr()` points to
        // writable aligned storage for `tcgetattr`.
        assert_eq!(
            unsafe { libc::tcgetattr(slave.as_raw_fd(), termios.as_mut_ptr()) },
            0
        );
        // SAFETY: `tcgetattr` succeeded above so `termios` is fully initialized.
        let mut termios = unsafe { termios.assume_init() };
        termios.c_lflag &= !(libc::ICANON | libc::ECHO);
        // SAFETY: `slave` is a live owned PTY slave FD and `&termios` is fully initialized.
        assert_eq!(
            unsafe { libc::tcsetattr(slave.as_raw_fd(), libc::TCSANOW, &termios) },
            0
        );
    }

    let updates = Arc::new(AtomicUsize::new(0));
    let on_update: Arc<dyn Fn() + Send + Sync> = {
        let updates = Arc::clone(&updates);
        Arc::new(move || {
            updates.fetch_add(1, Ordering::SeqCst);
        })
    };
    let ctx = PtyReaderContext {
        master: Arc::new(master),
        write_lock: Arc::new(Mutex::new(())),
        state: Arc::new(Mutex::new(PtyState::new(24, 80))),
        child: Arc::new(Mutex::new(ChildProcess {
            pid: 0,
            reaped: true,
            exit_code: Some(0),
        })),
        shutdown: Arc::new(AtomicBool::new(false)),
        exited: Arc::new(AtomicBool::new(false)),
        on_update,
    };
    let mut scanner = TerminalScanner::default();
    let mut sync = SyncOutputState::default();
    let mut pending_replies = VecDeque::new();

    let started = Instant::now();
    {
        let _guard = ctx
            .write_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        process_pty_chunk(
            &ctx,
            b"\x1b[c\x1b[6n",
            &mut scanner,
            &mut sync,
            &mut pending_replies,
        );
    }
    assert!(
        started.elapsed() < Duration::from_millis(100),
        "reader reply blocked while write_lock was held"
    );
    assert_eq!(updates.load(Ordering::SeqCst), 1);
    assert!(
        !pending_replies.is_empty(),
        "contended reply must be queued instead of dropped"
    );

    drain_pending_replies(&ctx, &mut pending_replies);
    assert!(
        pending_replies.is_empty(),
        "queued replies must drain once write_lock releases"
    );
    let mut buf = [0u8; 64];
    // SAFETY: `slave` is a live non-blocking PTY slave FD and `buf` is a valid writable stack
    // buffer of length `buf.len()`.
    let n = unsafe { libc::read(slave.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
    assert!(
        n > 0,
        "expected queued DA1+CPR replies on slave PTY fd, got {n}"
    );
    assert_eq!(&buf[..n as usize], b"\x1b[?62;c\x1b[1;1R");
}

#[cfg(target_os = "linux")]
#[test]
fn reap_child_on_eof_reaps_zombie_leader_without_spurious_grace_sleep() {
    use std::os::unix::process::CommandExt;
    use std::process::Command;

    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", "exit 7"]);
    // SAFETY: `setpgid(0, 0)` is async-signal-safe and puts the child in its own process group.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setpgid(0, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = cmd.spawn().expect("spawn short-lived child");
    let pid = child.id() as libc::pid_t;
    drop(child);

    let child_arc = Arc::new(Mutex::new(ChildProcess {
        pid,
        reaped: false,
        exit_code: None,
    }));
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if child_arc.lock().unwrap().exited_status_nowait().is_some() {
            break;
        }
        assert!(Instant::now() < deadline, "child did not exit");
        std::thread::sleep(Duration::from_millis(2));
    }
    // Sanity: kill(-pid, 0) succeeds while `pid` is an unreaped zombie leader.
    assert_eq!(unsafe { libc::kill(-pid, 0) }, 0);

    let (master, _slave) = open_pty_pair(24, 80).expect("open pty pair");
    let ctx = PtyReaderContext {
        master: Arc::new(master),
        write_lock: Arc::new(Mutex::new(())),
        state: Arc::new(Mutex::new(PtyState::new(24, 80))),
        child: Arc::clone(&child_arc),
        shutdown: Arc::new(AtomicBool::new(false)),
        exited: Arc::new(AtomicBool::new(false)),
        on_update: Arc::new(|| {}),
    };

    let started = Instant::now();
    super::reader::reap_child_on_eof(&ctx);
    let elapsed = started.elapsed();

    let guard = child_arc.lock().unwrap();
    assert!(guard.reaped, "zombie child must be reaped immediately");
    assert_eq!(guard.exit_code, Some(7));
    assert!(
        elapsed < Duration::from_millis(18),
        "reap_child_on_eof stalled for {elapsed:?} treating zombie leader as live PGID member"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn parse_proc_stat_handles_parens_and_spaces_in_comm() {
    let line = "4242 (my (weird) proc) Z 100 4242 4242 0 -1 0 0 0 0 0";
    assert_eq!(
        super::parse_proc_stat_state_and_pgrp(line),
        Some(('Z', 4242))
    );
    let running = "4243 (sh) S 4242 4242 4242 0 -1 0 0 0 0 0";
    assert_eq!(
        super::parse_proc_stat_state_and_pgrp(running),
        Some(('S', 4242))
    );
}
