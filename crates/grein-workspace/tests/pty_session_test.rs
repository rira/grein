mod common;

use std::time::{Duration, Instant};

use common::UpdateSignal;
use grein_workspace::pty_session::{InteractivePtySession, PtyCell, PtyColor, PtyScreenSnapshot};

#[test]
fn test_spawn_in_temp_dir_renders_pwd() {
    let dir = tempfile::tempdir().expect("tempdir");
    let expected_cwd = std::fs::canonicalize(dir.path()).expect("canonicalize tempdir");
    let expected_str = expected_cwd.to_str().expect("utf8 path").to_string();

    let signal = UpdateSignal::new();
    let session =
        InteractivePtySession::spawn(dir.path(), 24, 160, Some("/bin/sh"), signal.callback())
            .expect("spawn pty session");

    assert!(session.child_pid() > 0);
    session
        .write_bytes(b"printf '\\n'; pwd\n")
        .expect("write pwd");

    let snap = signal.wait_for(&session, Duration::from_secs(5), |s| {
        s.plain_text()
            .lines()
            .any(|line| line.trim() == expected_str)
    });
    assert!(!snap.exited);
    assert_eq!(snap.exit_code, None);
}

#[test]
fn test_stateful_shell_persists_env_and_cwd() {
    let dir = tempfile::tempdir().expect("tempdir");
    let signal = UpdateSignal::new();
    let session =
        InteractivePtySession::spawn(dir.path(), 24, 120, Some("/bin/sh"), signal.callback())
            .expect("spawn pty session");

    session
        .write_bytes(b"export GREIN_PTY_TEST=ok123\n")
        .expect("export env var");
    session
        .write_bytes(b"printf '\\nENV_VAL=%s\\n' \"$GREIN_PTY_TEST\"\n")
        .expect("echo env var");

    signal.wait_for(&session, Duration::from_secs(5), |s| {
        s.plain_text()
            .lines()
            .any(|line| line.trim() == "ENV_VAL=ok123")
    });

    session
        .write_bytes(b"cd / && printf '\\n' && pwd\n")
        .expect("cd root");
    signal.wait_for(&session, Duration::from_secs(5), |s| {
        s.plain_text().lines().any(|line| line.trim() == "/")
    });
}

#[test]
fn test_ctrl_c_interrupts_sleep_and_keeps_shell_alive() {
    let dir = tempfile::tempdir().expect("tempdir");
    let signal = UpdateSignal::new();
    let session =
        InteractivePtySession::spawn(dir.path(), 24, 120, Some("/bin/sh"), signal.callback())
            .expect("spawn pty session");

    session
        .write_bytes(b"printf '\\nSLEEP_%s\\n' READY && sleep 30\n")
        .expect("start sleep");
    signal.wait_for(&session, Duration::from_secs(5), |s| {
        s.plain_text()
            .lines()
            .any(|line| line.trim() == "SLEEP_READY")
    });

    std::thread::sleep(Duration::from_millis(80));
    let interrupt_started = Instant::now();
    session.write_bytes(b"\x03").expect("send ctrl-c");
    std::thread::sleep(Duration::from_millis(120));
    session
        .write_bytes(b"printf '\\nAFTER_%s\\n' CTRL_C\n")
        .expect("echo marker after ctrl-c");

    signal.wait_for(&session, Duration::from_secs(5), |s| {
        s.plain_text()
            .lines()
            .any(|line| line.trim() == "AFTER_CTRL_C")
    });

    assert!(
        interrupt_started.elapsed() < Duration::from_secs(5),
        "Ctrl+C must interrupt sleep 30 promptly"
    );
}

#[test]
fn test_dynamic_resize_updates_snapshot_and_tty_winsize() {
    let dir = tempfile::tempdir().expect("tempdir");
    let signal = UpdateSignal::new();
    let session =
        InteractivePtySession::spawn(dir.path(), 24, 80, Some("/bin/sh"), signal.callback())
            .expect("spawn pty session");

    let initial = session.snapshot();
    assert_eq!(initial.rows, 24);
    assert_eq!(initial.cols, 80);

    session.resize(42, 110).expect("resize pty");
    let resized = session.snapshot();
    assert_eq!(resized.rows, 42);
    assert_eq!(resized.cols, 110);
    assert_eq!(resized.cells.len(), 42);
    assert_eq!(resized.cells[0].len(), 110);

    session
        .write_bytes(b"printf '\\n'; stty size\n")
        .expect("query stty size");
    signal.wait_for(&session, Duration::from_secs(5), |s| {
        s.plain_text().lines().any(|line| line.trim() == "42 110")
    });
}

#[test]
fn test_truecolor_rgb_and_wide_utf8_emoji_cells() {
    let dir = tempfile::tempdir().expect("tempdir");
    let signal = UpdateSignal::new();
    let session =
        InteractivePtySession::spawn(dir.path(), 24, 120, Some("/bin/sh"), signal.callback())
            .expect("spawn pty session");

    session
        .write_bytes("printf '\\033[38;2;255;100;50m📦XY\\033[0m\\n'\n".as_bytes())
        .expect("write truecolor wide utf8");

    let snap = signal.wait_for(&session, Duration::from_secs(5), |s| {
        find_colored_emoji_cell(s).is_some()
    });

    let (row_idx, col_idx) = find_colored_emoji_cell(&snap).expect("colored emoji cell");
    let row = &snap.cells[row_idx];
    assert_eq!(row[col_idx].contents, "📦");
    assert_eq!(row[col_idx].fg, PtyColor::Rgb(255, 100, 50));
    assert!(!row[col_idx].is_wide_continuation);

    assert!(
        row[col_idx + 1].is_wide_continuation,
        "cell after wide emoji must be wide continuation: {:?}",
        row[col_idx + 1]
    );
    assert_eq!(row[col_idx + 2].contents, "X");
    assert_eq!(row[col_idx + 2].fg, PtyColor::Rgb(255, 100, 50));
    assert!(!row[col_idx + 2].is_wide_continuation);

    assert_eq!(row[col_idx + 3].contents, "Y");
    assert_eq!(row[col_idx + 3].fg, PtyColor::Rgb(255, 100, 50));
    assert!(!row[col_idx + 3].is_wide_continuation);

    assert!(
        snap.plain_text().contains("📦XY"),
        "plain_text should contain 📦XY without wide-char gap: {}",
        snap.plain_text()
    );
}

#[test]
fn test_shell_exit_updates_snapshot_status() {
    let dir = tempfile::tempdir().expect("tempdir");
    let signal = UpdateSignal::new();
    let session =
        InteractivePtySession::spawn(dir.path(), 24, 120, Some("/bin/sh"), signal.callback())
            .expect("spawn pty session");

    session.write_bytes(b"exit 42\n").expect("exit shell");
    let snap = signal.wait_for(&session, Duration::from_secs(5), |s| s.exited);
    assert!(snap.exited);
    assert_eq!(snap.exit_code, Some(42));
}

#[test]
fn test_dsr_cursor_and_status_queries_are_answered() {
    let dir = tempfile::tempdir().expect("tempdir");
    let signal = UpdateSignal::new();
    let session =
        InteractivePtySession::spawn(dir.path(), 24, 120, Some("/bin/sh"), signal.callback())
            .expect("spawn pty session");

    session
        .write_bytes(
            b"stty raw -echo; printf '\\033[5n'; r5=$(dd bs=4 count=1 2>/dev/null); printf '\\033[2;4H\\033[6n'; r6=$(dd bs=6 count=1 2>/dev/null); stty sane; printf 'DSR5=%s DSR6=%s\\n' \"$(printf '%s' \"$r5\" | tr '\\033' 'E')\" \"$(printf '%s' \"$r6\" | tr '\\033' 'E')\"\n",
        )
        .expect("run dsr query script");

    signal.wait_for(&session, Duration::from_secs(5), |s| {
        s.plain_text().contains("DSR5=E[0n DSR6=E[2;4R")
    });
}

#[test]
fn test_da1_da2_and_osc_color_queries_are_answered() {
    let dir = tempfile::tempdir().expect("tempdir");
    let signal = UpdateSignal::new();
    let session =
        InteractivePtySession::spawn(dir.path(), 24, 160, Some("/bin/sh"), signal.callback())
            .expect("spawn pty session");

    session
        .write_bytes(
            b"stty raw -echo; \
              printf '\\033[c'; da1=$(dd bs=1 count=7 2>/dev/null); \
              printf '\\033[0c'; da1z=$(dd bs=1 count=7 2>/dev/null); \
              printf '\\033[>c'; da2=$(dd bs=1 count=10 2>/dev/null); \
              printf '\\033[>0c'; da2z=$(dd bs=1 count=10 2>/dev/null); \
              printf '\\033]10;?\\007'; fg=$(dd bs=1 count=25 2>/dev/null); \
              printf '\\033]11;?\\033\\\\'; bg=$(dd bs=1 count=25 2>/dev/null); \
              stty sane; \
              printf '\\nPROBE_OK=%s|%s|%s|%s|%s|%s\\n' \
              \"$(printf '%s' \"$da1\" | tr '\\033' 'E')\" \
              \"$(printf '%s' \"$da1z\" | tr '\\033' 'E')\" \
              \"$(printf '%s' \"$da2\" | tr '\\033' 'E')\" \
              \"$(printf '%s' \"$da2z\" | tr '\\033' 'E')\" \
              \"$(printf '%s' \"$fg\" | tr '\\033' 'E')\" \
              \"$(printf '%s' \"$bg\" | tr '\\033' 'E')\"\n",
        )
        .expect("run capability probe script");

    signal.wait_for(&session, Duration::from_secs(5), |s| {
        s.plain_text().lines().any(|line| {
            line.trim()
                == "PROBE_OK=E[?62;c|E[?62;c|E[>0;10;1c|E[>0;10;1c|E]10;rgb:e5e5/e5e5/e5e5E\\|E]11;rgb:0000/0000/0000E\\"
        })
    });
}

#[test]
fn test_osc7_live_cwd_tracking() {
    let dir = tempfile::tempdir().expect("tempdir");
    let signal = UpdateSignal::new();
    let session =
        InteractivePtySession::spawn(dir.path(), 24, 120, Some("/bin/sh"), signal.callback())
            .expect("spawn pty session");

    assert_eq!(session.snapshot().cwd, None);

    session
        .write_bytes(b"printf '\\033]7;file://localhost/tmp/my%%20dir\\007\\n'\n")
        .expect("emit osc 7 bel");
    let snap = signal.wait_for(&session, Duration::from_secs(5), |s| {
        s.cwd.as_deref() == Some("/tmp/my dir")
    });
    assert_eq!(snap.cwd.as_deref(), Some("/tmp/my dir"));

    session
        .write_bytes(b"printf '\\033]7;file:///tmp/plain%%2Bpath\\033\\\\\\n'\n")
        .expect("emit osc 7 st");
    let snap = signal.wait_for(&session, Duration::from_secs(5), |s| {
        s.cwd.as_deref() == Some("/tmp/plain+path")
    });
    assert_eq!(snap.cwd.as_deref(), Some("/tmp/plain+path"));

    session
        .write_bytes(b"printf '\\033]7;file:///tmp/caf%%C3%%A9\\007\\n'\n")
        .expect("emit osc 7 utf8");
    let snap = signal.wait_for(&session, Duration::from_secs(5), |s| {
        s.cwd.as_deref() == Some("/tmp/café")
    });
    assert_eq!(snap.cwd.as_deref(), Some("/tmp/café"));
}

#[test]
fn test_scrollback_navigation_and_write_snaps_back() {
    let dir = tempfile::tempdir().expect("tempdir");
    let signal = UpdateSignal::new();
    let session =
        InteractivePtySession::spawn(dir.path(), 10, 80, Some("/bin/sh"), signal.callback())
            .expect("spawn 10-row pty session");

    session
        .write_bytes(
            b"printf '\\n'; i=1; while [ \"$i\" -le 50 ]; do printf 'SEQ_%02d\\n' \"$i\"; i=$((i+1)); done; printf 'SEQ_DONE\\n'\n",
        )
        .expect("flood 50 lines");

    let live = signal.wait_for(&session, Duration::from_secs(5), |s| {
        let text = s.plain_text();
        text.lines().any(|line| line.trim() == "SEQ_50")
            && text.lines().any(|line| line.trim() == "SEQ_DONE")
    });
    assert_eq!(live.scrollback_offset, 0);
    assert!(
        !live
            .plain_text()
            .lines()
            .any(|line| line.trim() == "SEQ_01"),
        "SEQ_01 should have scrolled off the 10-row live viewport"
    );

    let offset = session.scroll_by(15);
    assert_eq!(offset, 15);
    let scrolled = session.snapshot();
    assert_eq!(scrolled.scrollback_offset, 15);
    let scrolled_text = scrolled.plain_text();
    assert!(
        !scrolled_text.lines().any(|line| line.trim() == "SEQ_50"),
        "live bottom line SEQ_50 should not be visible when scrolled up 15 rows:\n{scrolled_text}"
    );
    assert!(
        scrolled_text.contains("SEQ_3"),
        "older SEQ_3x lines should be visible when scrolled up 15 rows:\n{scrolled_text}"
    );

    let max_offset = session.scroll_by(10_000);
    assert!(
        max_offset >= 40,
        "expected >= 40 scrollback rows, got {max_offset}"
    );
    let top = session.snapshot();
    assert_eq!(top.scrollback_offset, max_offset);
    assert!(
        top.plain_text().lines().any(|line| line.trim() == "SEQ_01"),
        "scrolling to top should expose SEQ_01:\n{}",
        top.plain_text()
    );

    let stepped_down = session.scroll_by(-5);
    assert_eq!(stepped_down, max_offset - 5);

    let reset_offset = session.set_scrollback(0);
    assert_eq!(reset_offset, 0);
    let back_live = session.snapshot();
    assert_eq!(back_live.scrollback_offset, 0);
    assert!(back_live
        .plain_text()
        .lines()
        .any(|line| line.trim() == "SEQ_50"));

    assert_eq!(session.scroll_by(15), 15);
    assert_eq!(session.snapshot().scrollback_offset, 15);

    session
        .write_bytes(b"\n")
        .expect("write newline while scrolled");
    let snapped = session.snapshot();
    assert_eq!(snapped.scrollback_offset, 0);
}

#[test]
fn test_plain_text_skips_wide_continuations_and_trims_trailing_spaces() {
    let snap = PtyScreenSnapshot {
        rows: 2,
        cols: 6,
        cells: vec![
            vec![
                PtyCell {
                    contents: "📦".to_string(),
                    ..PtyCell::default()
                },
                PtyCell {
                    contents: String::new(),
                    is_wide_continuation: true,
                    ..PtyCell::default()
                },
                PtyCell {
                    contents: "X".to_string(),
                    ..PtyCell::default()
                },
                PtyCell::default(),
                PtyCell {
                    contents: "Y".to_string(),
                    ..PtyCell::default()
                },
                PtyCell::default(),
            ],
            vec![PtyCell::default(); 6],
        ],
        ..PtyScreenSnapshot::default()
    };
    assert_eq!(snap.plain_text(), "📦X Y");
}

#[test]
fn test_spawn_and_spawn_with_env_inject_grein_and_custom_vars() {
    let dir = tempfile::tempdir().expect("tempdir");

    let signal_default = UpdateSignal::new();
    let session_default = InteractivePtySession::spawn(
        dir.path(),
        24,
        160,
        Some("/bin/sh"),
        signal_default.callback(),
    )
    .expect("spawn default pty session");

    session_default
        .write_bytes(b"printf '\\nDEF_GREIN=%s\\n' \"${GREIN:-UNSET}\"\n")
        .expect("print default GREIN");
    signal_default.wait_for(&session_default, Duration::from_secs(5), |s| {
        s.plain_text()
            .lines()
            .any(|line| line.trim() == "DEF_GREIN=1")
    });

    let signal_custom = UpdateSignal::new();
    let session_custom = InteractivePtySession::spawn_with_env(
        dir.path(),
        24,
        160,
        Some("/bin/sh"),
        &[
            ("GREIN_THREAD_ID", "thread-99"),
            ("GREIN_WORKTREE", "/tmp/worktree-99"),
        ],
        signal_custom.callback(),
    )
    .expect("spawn_with_env pty session");

    session_custom
        .write_bytes(
            b"printf '\\nCUSTOM=%s|%s|%s\\n' \"${GREIN:-UNSET}\" \"${GREIN_THREAD_ID:-UNSET}\" \"${GREIN_WORKTREE:-UNSET}\"\n",
        )
        .expect("print custom env vars");
    signal_custom.wait_for(&session_custom, Duration::from_secs(5), |s| {
        s.plain_text()
            .lines()
            .any(|line| line.trim() == "CUSTOM=1|thread-99|/tmp/worktree-99")
    });
}

#[test]
fn test_write_bytes_returns_promptly_after_child_exit() {
    let dir = tempfile::tempdir().expect("tempdir");
    let signal = UpdateSignal::new();
    let session =
        InteractivePtySession::spawn(dir.path(), 24, 80, Some("/bin/sh"), signal.callback())
            .expect("spawn pty session");

    session.write_bytes(b"exit 0\n").expect("exit shell");
    let snap = signal.wait_for(&session, Duration::from_secs(5), |s| s.exited);
    assert!(snap.exited);

    let started = Instant::now();
    let res = session.write_bytes(b"echo after-exit\n");
    assert!(
        res.is_err(),
        "write_bytes after child exit should return Err instead of hanging"
    );
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "write_bytes after child exit took too long: {:?}",
        started.elapsed()
    );
}

#[test]
fn test_scrollback_navigation_and_write_snaps_back_concurrent_stress() {
    let dir = tempfile::tempdir().expect("tempdir");
    let handles: Vec<_> = (0..4)
        .map(|worker| {
            let root = dir.path().to_path_buf();
            std::thread::spawn(move || {
                for iter in 0..3 {
                    let signal = UpdateSignal::new();
                    let session = InteractivePtySession::spawn(
                        &root,
                        10,
                        80,
                        Some("/bin/sh"),
                        signal.callback(),
                    )
                    .expect("spawn pty");
                    let cmd = format!(
                        "printf '\\n'; i=1; while [ \"$i\" -le 30 ]; do printf 'W{worker}_{iter}_%02d\\n' \"$i\"; i=$((i+1)); done; printf 'DONE_{worker}_{iter}\\n'\n"
                    );
                    session.write_bytes(cmd.as_bytes()).expect("write flood");
                    let marker = format!("DONE_{worker}_{iter}");
                    signal.wait_for(&session, Duration::from_secs(5), |s| {
                        s.plain_text().lines().any(|line| line.trim() == marker)
                    });
                    assert!(session.scroll_by(10) > 0);
                    session.write_bytes(b"\n").expect("snap back");
                    assert_eq!(session.snapshot().scrollback_offset, 0);
                }
            })
        })
        .collect();
    for handle in handles {
        handle.join().expect("concurrent scrollback worker");
    }
}

#[test]
fn test_write_bytes_and_try_write_bytes_preserve_scrollback_on_error() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    let dir = tempfile::tempdir().expect("tempdir");
    let signal = UpdateSignal::new();
    let test_tid = std::thread::current().id();
    let caller_updates = Arc::new(AtomicUsize::new(0));
    let caller_updates_cb = Arc::clone(&caller_updates);
    let signal_cb = signal.callback();
    let on_update = Arc::new(move || {
        if std::thread::current().id() == test_tid {
            caller_updates_cb.fetch_add(1, Ordering::SeqCst);
        }
        signal_cb();
    });
    let session = InteractivePtySession::spawn(dir.path(), 10, 80, Some("/bin/sh"), on_update)
        .expect("spawn pty session");

    session
        .write_bytes(
            b"printf '\\n'; i=1; while [ \"$i\" -le 30 ]; do printf 'LINE_%02d\\n' \"$i\"; i=$((i+1)); done; printf 'DONE_FLOOD\\n'\n",
        )
        .expect("flood lines");
    signal.wait_for(&session, Duration::from_secs(5), |s| {
        s.plain_text()
            .lines()
            .any(|line| line.trim() == "DONE_FLOOD")
    });

    session.write_bytes(b"exit 0\n").expect("exit shell");
    signal.wait_for(&session, Duration::from_secs(5), |s| {
        s.exited && s.exit_code == Some(0)
    });
    assert!(session.is_exited());

    let offset = session.scroll_by(10);
    assert!(offset > 0, "expected non-zero scrollback offset");
    let updates_before = caller_updates.load(Ordering::SeqCst);

    let try_err = session
        .try_write_bytes(b"a")
        .expect_err("try_write_bytes must fail after exit");
    assert_eq!(try_err.kind(), std::io::ErrorKind::BrokenPipe);
    assert_eq!(session.snapshot().scrollback_offset, offset);

    let write_err = session
        .write_bytes(b"a")
        .expect_err("write_bytes must fail after exit");
    assert_eq!(write_err.kind(), std::io::ErrorKind::BrokenPipe);
    assert_eq!(session.snapshot().scrollback_offset, offset);
    assert_eq!(
        caller_updates.load(Ordering::SeqCst),
        updates_before,
        "failed writes must not emit on_update"
    );
}

fn find_colored_emoji_cell(snapshot: &PtyScreenSnapshot) -> Option<(usize, usize)> {
    for (r, row) in snapshot.cells.iter().enumerate() {
        for (c, cell) in row.iter().enumerate() {
            if cell.contents == "📦" && cell.fg == PtyColor::Rgb(255, 100, 50) {
                return Some((r, c));
            }
        }
    }
    None
}
