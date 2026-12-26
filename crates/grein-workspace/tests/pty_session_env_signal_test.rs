mod common;

use std::time::Duration;

use common::UpdateSignal;
use grein_workspace::pty_session::{InteractivePtySession, PtyScreenSnapshot};

const SCRUBBED_TERMINAL_ENV_VARS: &[&str] = &[
    "TERM_PROGRAM",
    "TERM_PROGRAM_VERSION",
    "KITTY_WINDOW_ID",
    "KITTY_INSTALLATION_DIR",
    "KITTY_PID",
    "GHOSTTY_RESOURCES_DIR",
    "GHOSTTY_BIN_DIR",
    "WEZTERM_PANE",
    "WEZTERM_EXECUTABLE",
    "TMUX",
    "TMUX_PANE",
    "ZELLIJ",
    "ZELLIJ_SESSION_NAME",
    "WT_SESSION",
];

fn run_isolated_subprocess(test_name: &str, flag: &str, extra_env: &[(&str, &str)]) -> bool {
    if std::env::var_os(flag).is_some() {
        return false;
    }
    let exe = std::env::current_exe().expect("current test executable");
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("--exact")
        .arg(test_name)
        .arg("--nocapture")
        .env(flag, "1");
    for &(key, value) in extra_env {
        cmd.env(key, value);
    }
    let output = cmd.output().expect("spawn isolated test subprocess");
    assert!(
        output.status.success(),
        "isolated subprocess `{test_name}` failed (status: {:?}):\nstdout:\n{}\nstderr:\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    true
}

#[cfg(unix)]
fn wait_for_prefixed_i32(
    signal: &UpdateSignal,
    session: &InteractivePtySession,
    prefix: &str,
) -> (PtyScreenSnapshot, i32) {
    let snap = signal.wait_for(session, Duration::from_secs(5), |s| {
        s.plain_text()
            .lines()
            .any(|line| line.trim().starts_with(prefix))
    });
    let line = snap
        .plain_text()
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with(prefix))
        .expect("prefixed line")
        .to_string();
    let value = line
        .strip_prefix(prefix)
        .unwrap()
        .parse()
        .expect("numeric suffix");
    (snap, value)
}

#[cfg(unix)]
fn extract_marked_section<'a>(text: &'a str, begin: &str, end: &str) -> Vec<&'a str> {
    text.lines()
        .skip_while(|line| line.trim() != begin)
        .skip(1)
        .take_while(|line| line.trim() != end)
        .map(str::trim)
        .collect()
}

#[test]
fn test_pty_scrubs_outer_terminal_env_vars_and_preserves_essential_env() {
    let sentinel_path = "/tmp/grein-pty-path-sentinel";
    let current_path = std::env::var("PATH").expect("PATH must be set in test environment");
    let test_path = format!("{sentinel_path}:{current_path}");
    let mut env_pairs: Vec<(String, String)> = vec![
        ("PATH".to_string(), test_path),
        (
            "GREIN_SENTINEL_PATH".to_string(),
            sentinel_path.to_string(),
        ),
        ("HOME".to_string(), "/tmp/grein-pty-test-home".to_string()),
        ("LANG".to_string(), "C".to_string()),
        ("LC_ALL".to_string(), "C".to_string()),
        (
            "STARSHIP_CONFIG".to_string(),
            "/tmp/grein-test-starship.toml".to_string(),
        ),
        ("TERM".to_string(), "xterm-kitty".to_string()),
        ("COLORTERM".to_string(), "24bit".to_string()),
    ];
    for &key in SCRUBBED_TERMINAL_ENV_VARS {
        env_pairs.push((key.to_string(), format!("outer_{key}")));
    }
    let extra_env: Vec<(&str, &str)> = env_pairs
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    if run_isolated_subprocess(
        "test_pty_scrubs_outer_terminal_env_vars_and_preserves_essential_env",
        "GREIN_PTY_ENV_SUBPROCESS",
        &extra_env,
    ) {
        return;
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let script_path = dir.path().join("check_env.sh");
    let mut script = String::from("printf '\\n'\n");
    for &key in SCRUBBED_TERMINAL_ENV_VARS {
        script.push_str(&format!(
            "eval \"val=\\${{{key}+SET}}\"\nprintf 'SCRUB_{key}=%s\\n' \"${{val:-UNSET}}\"\n"
        ));
    }
    script.push_str(
        "printf 'PRESERVED_TERM=%s\\n' \"$TERM\"\n\
         printf 'PRESERVED_COLORTERM=%s\\n' \"$COLORTERM\"\n\
         printf 'PRESERVED_STARSHIP=%s\\n' \"$STARSHIP_CONFIG\"\n\
         printf 'PRESERVED_HOME=%s\\n' \"$HOME\"\n\
         printf 'PRESERVED_LANG=%s\\n' \"$LANG\"\n\
         printf 'PRESERVED_LC_ALL=%s\\n' \"$LC_ALL\"\n\
         case \":$PATH:\" in\n\
             *\":$GREIN_SENTINEL_PATH:\"*) printf 'PRESERVED_PATH=OK\\n' ;;\n\
             *) printf 'PRESERVED_PATH=MISMATCH:%s\\n' \"$PATH\" ;;\n\
         esac\n\
         printf 'CHECK_ENV_DONE\\n'\n",
    );
    std::fs::write(&script_path, script).expect("write check_env.sh");

    let signal = UpdateSignal::new();
    let session =
        InteractivePtySession::spawn(dir.path(), 48, 160, Some("/bin/sh"), signal.callback())
            .expect("spawn pty session");

    session
        .write_bytes(b". ./check_env.sh\n")
        .expect("run check_env.sh");

    let snap = signal.wait_for(&session, Duration::from_secs(5), |s| {
        s.plain_text()
            .lines()
            .any(|line| line.trim() == "CHECK_ENV_DONE")
    });
    let text = snap.plain_text();
    let lines: Vec<&str> = text.lines().map(str::trim).collect();

    for &key in SCRUBBED_TERMINAL_ENV_VARS {
        let expected = format!("SCRUB_{key}=UNSET");
        assert!(
            lines.contains(&expected.as_str()),
            "expected `{expected}` in PTY output:\n{text}"
        );
    }
    for expected in [
        "PRESERVED_TERM=xterm-256color",
        "PRESERVED_COLORTERM=truecolor",
        "PRESERVED_STARSHIP=/tmp/grein-test-starship.toml",
        "PRESERVED_HOME=/tmp/grein-pty-test-home",
        "PRESERVED_LANG=C",
        "PRESERVED_LC_ALL=C",
        "PRESERVED_PATH=OK",
    ] {
        assert!(
            lines.contains(&expected),
            "expected `{expected}` in PTY output:\n{text}"
        );
    }
}

#[cfg(unix)]
#[test]
fn test_pty_child_resets_signal_mask_and_dispositions() {
    if run_isolated_subprocess(
        "test_pty_child_resets_signal_mask_and_dispositions",
        "GREIN_PTY_SIGNAL_SUBPROCESS",
        &[],
    ) {
        return;
    }

    const SIGNALS_TO_POISON: &[libc::c_int] = &[
        libc::SIGINT,
        libc::SIGQUIT,
        libc::SIGTSTP,
        libc::SIGTTIN,
        libc::SIGTTOU,
        libc::SIGCHLD,
        libc::SIGPIPE,
    ];

    unsafe {
        let mut block_set = std::mem::MaybeUninit::<libc::sigset_t>::uninit();
        assert_eq!(libc::sigemptyset(block_set.as_mut_ptr()), 0);
        let mut block_set = block_set.assume_init();
        for &sig in SIGNALS_TO_POISON {
            assert_eq!(libc::sigaddset(&mut block_set, sig), 0);
        }
        assert_eq!(
            libc::sigprocmask(libc::SIG_BLOCK, &block_set, std::ptr::null_mut()),
            0
        );
        for &sig in SIGNALS_TO_POISON {
            assert_ne!(libc::signal(sig, libc::SIG_IGN), libc::SIG_ERR);
        }
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let signal = UpdateSignal::new();
    let session =
        InteractivePtySession::spawn(dir.path(), 40, 140, Some("/bin/sh"), signal.callback())
            .expect("spawn pty session");

    session
        .write_bytes(
            b"sh -c 'kill -PIPE $$; echo SURVIVED_PIPE'; printf '\\nPIPE_RC=%s\\n' \"$?\"\n",
        )
        .expect("run SIGPIPE check");
    let (snap, pipe_rc) = wait_for_prefixed_i32(&signal, &session, "PIPE_RC=");
    assert_eq!(
        pipe_rc,
        128 + libc::SIGPIPE,
        "SIGPIPE must terminate child with 128+SIGPIPE, got {pipe_rc} in:\n{}",
        snap.plain_text()
    );
    assert!(
        !snap
            .plain_text()
            .lines()
            .any(|line| line.trim() == "SURVIVED_PIPE"),
        "child survived SIGPIPE:\n{}",
        snap.plain_text()
    );

    session
        .write_bytes(b"ulimit -c 0 && printf '\\nQUIT_SLEEP_%s\\n' READY && sleep 30\n")
        .expect("start sleep for SIGQUIT");
    signal.wait_for(&session, Duration::from_secs(5), |s| {
        s.plain_text()
            .lines()
            .any(|line| line.trim() == "QUIT_SLEEP_READY")
    });
    std::thread::sleep(Duration::from_millis(80));
    session.write_bytes(b"\x1c").expect("send ctrl-backslash");
    std::thread::sleep(Duration::from_millis(120));
    session
        .write_bytes(b"printf '\\nQUIT_RC=%s\\n' \"$?\"\n")
        .expect("check SIGQUIT exit status");
    let (snap, quit_rc) = wait_for_prefixed_i32(&signal, &session, "QUIT_RC=");
    assert_eq!(
        quit_rc,
        128 + libc::SIGQUIT,
        "SIGQUIT must terminate child with 128+SIGQUIT, got {quit_rc} in:\n{}",
        snap.plain_text()
    );

    session
        .write_bytes(b"printf '\\nTRAP_%s\\n' BEGIN; sh -c 'trap'; printf '\\nTRAP_%s\\n' END\n")
        .expect("run trap check");
    let snap = signal.wait_for(&session, Duration::from_secs(5), |s| {
        s.plain_text().lines().any(|line| line.trim() == "TRAP_END")
    });
    let text = snap.plain_text();
    let trap_section = extract_marked_section(&text, "TRAP_BEGIN", "TRAP_END").join("\n");
    assert!(
        !trap_section.contains("trap -- ''"),
        "unexpected inherited ignored signals in `sh -c trap`:\n{trap_section}"
    );

    #[cfg(target_os = "linux")]
    {
        session
            .write_bytes(
                b"printf '\\nPROC_%s\\n' BEGIN; grep -E '^(SigBlk|SigIgn):' /proc/self/status; printf '\\nPROC_%s\\n' END\n",
            )
            .expect("check /proc/self/status SigBlk and SigIgn");
        let snap = signal.wait_for(&session, Duration::from_secs(5), |s| {
            s.plain_text().lines().any(|line| line.trim() == "PROC_END")
        });
        let text = snap.plain_text();
        let proc_section = extract_marked_section(&text, "PROC_BEGIN", "PROC_END");
        assert!(
            proc_section
                .iter()
                .any(|line| line.starts_with("SigBlk:") && line.ends_with("0000000000000000")),
            "expected empty SigBlk mask in PTY child:\n{text}"
        );
        assert!(
            proc_section
                .iter()
                .any(|line| line.starts_with("SigIgn:") && line.ends_with("0000000000000000")),
            "expected empty SigIgn mask in PTY child:\n{text}"
        );
    }

    session
        .write_bytes(b"printf '\\nSIG_SLEEP_%s\\n' READY && sleep 30\n")
        .expect("start sleep");
    signal.wait_for(&session, Duration::from_secs(5), |s| {
        s.plain_text()
            .lines()
            .any(|line| line.trim() == "SIG_SLEEP_READY")
    });
    std::thread::sleep(Duration::from_millis(80));
    session.write_bytes(b"\x03").expect("send ctrl-c");
    std::thread::sleep(Duration::from_millis(120));
    session
        .write_bytes(b"printf '\\nSIG_AFTER_%s\\n' CTRL_C\n")
        .expect("marker after ctrl-c");
    signal.wait_for(&session, Duration::from_secs(5), |s| {
        s.plain_text()
            .lines()
            .any(|line| line.trim() == "SIG_AFTER_CTRL_C")
    });
}
