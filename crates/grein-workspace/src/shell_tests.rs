use super::*;

#[test]
fn test_empty_command_returns_invalid_input() {
    let dir = tempfile::tempdir().expect("tempdir");
    let err = run_shell_command_blocking(dir.path(), "   \n\t ", Duration::from_secs(1), 1024)
        .expect_err("empty command must fail");
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
}

#[test]
fn test_captures_stdout_and_stderr_and_exit_code() {
    let dir = tempfile::tempdir().expect("tempdir");
    let output = run_shell_command_blocking(
        dir.path(),
        "printf 'hello stdout\\n'; printf 'hello stderr\\n' >&2; exit 7",
        Duration::from_secs(5),
        4096,
    )
    .expect("shell command runs");

    assert_eq!(
        output.command,
        "printf 'hello stdout\\n'; printf 'hello stderr\\n' >&2; exit 7"
    );
    assert_eq!(output.stdout, "hello stdout\n");
    assert_eq!(output.stderr, "hello stderr\n");
    assert_eq!(output.exit_code, 7);
    assert!(!output.timed_out);
}

#[test]
fn test_respects_cwd() {
    let dir = tempfile::tempdir().expect("tempdir");
    let sub = dir.path().join("nested_cwd");
    std::fs::create_dir_all(&sub).expect("create sub");

    let output = run_shell_command_blocking(&sub, "pwd", Duration::from_secs(5), 4096)
        .expect("pwd succeeds");

    let expected = std::fs::canonicalize(&sub).expect("canonical sub");
    let actual = std::fs::canonicalize(output.stdout.trim()).expect("canonical actual");
    assert_eq!(actual, expected);
    assert_eq!(output.exit_code, 0);
    assert!(!output.timed_out);
}

#[test]
fn test_timeout_enforced_and_collects_partial_output() {
    let dir = tempfile::tempdir().expect("tempdir");
    let started = Instant::now();
    let output = run_shell_command_blocking(
        dir.path(),
        "printf 'before sleep\\n'; printf 'err before\\n' >&2; sleep 5; printf 'after\\n'",
        Duration::from_millis(80),
        4096,
    )
    .expect("timeout returns output struct");

    assert!(
        started.elapsed() < Duration::from_secs(2),
        "timeout must return promptly without waiting for sleep"
    );
    assert!(output.timed_out);
    assert_eq!(output.exit_code, -1);
    assert!(
        output.stdout.contains("before sleep"),
        "stdout so far should be retained: {:?}",
        output.stdout
    );
    assert!(
        !output.stdout.contains("after"),
        "output after sleep must not appear: {:?}",
        output.stdout
    );
    assert!(
        output.stderr.contains("err before"),
        "stderr so far should be retained: {:?}",
        output.stderr
    );
}

#[test]
fn test_utf8_safe_truncation_on_stdout_and_stderr() {
    let dir = tempfile::tempdir().expect("tempdir");
    let output = run_shell_command_blocking(
        dir.path(),
        "printf 'ab🦀cd'; printf 'xy🦀zw' >&2",
        Duration::from_secs(5),
        4,
    )
    .expect("truncated command runs");

    assert_eq!(output.stdout, "ab\n...[truncated]");
    assert_eq!(output.stderr, "xy\n...[truncated]");
    assert_eq!(output.exit_code, 0);
    assert!(!output.timed_out);

    let exact =
        run_shell_command_blocking(dir.path(), "printf 'ab🦀cd'", Duration::from_secs(5), 8)
            .expect("exact fit runs");
    assert_eq!(exact.stdout, "ab🦀cd");
}

#[test]
fn test_large_output_beyond_limit_does_not_deadlock() {
    let dir = tempfile::tempdir().expect("tempdir");
    let output = run_shell_command_blocking(
        dir.path(),
        "awk 'BEGIN { for (i = 0; i < 20000; i++) printf \"0123456789\" }'",
        Duration::from_secs(5),
        32,
    )
    .expect("large output command finishes cleanly");

    assert_eq!(output.exit_code, 0);
    assert!(!output.timed_out);
    assert_eq!(
        output.stdout,
        "01234567890123456789012345678901\n...[truncated]"
    );
}

#[test]
fn test_zero_max_output_bytes_and_missing_cwd() {
    let dir = tempfile::tempdir().expect("tempdir");

    let empty = run_shell_command_blocking(dir.path(), "true", Duration::from_secs(5), 0)
        .expect("empty output with zero cap succeeds");
    assert_eq!(empty.stdout, "");
    assert_eq!(empty.stderr, "");

    let truncated =
        run_shell_command_blocking(dir.path(), "printf 'abc'", Duration::from_secs(5), 0)
            .expect("non-empty output with zero cap truncates");
    assert_eq!(truncated.stdout, "\n...[truncated]");

    let missing = dir.path().join("does-not-exist");
    let err = run_shell_command_blocking(&missing, "true", Duration::from_secs(5), 1024)
        .expect_err("missing cwd must fail");
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
}

#[test]
fn test_pty_empty_command_and_missing_cwd() {
    let dir = tempfile::tempdir().expect("tempdir");
    let err = run_shell_command_with_pty_blocking(
        dir.path(),
        "   \n\t ",
        Duration::from_secs(1),
        1024,
    )
    .expect_err("empty command must fail");
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);

    let missing = dir.path().join("does-not-exist-pty");
    let err =
        run_shell_command_with_pty_blocking(&missing, "true", Duration::from_secs(5), 1024)
            .expect_err("missing cwd must fail");
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
}

#[test]
fn test_pty_captures_separate_stdout_stderr_and_exit_code() {
    let dir = tempfile::tempdir().expect("tempdir");
    let output = run_shell_command_with_pty_blocking(
        dir.path(),
        "printf 'line1\\nline2\\n'; printf 'err1\\n' >&2; exit 7",
        Duration::from_secs(5),
        4096,
    )
    .expect("pty shell command runs");

    assert_eq!(
        output.command,
        "printf 'line1\\nline2\\n'; printf 'err1\\n' >&2; exit 7"
    );
    assert_eq!(output.stdout, "line1\nline2\n");
    assert_eq!(output.stderr, "err1\n");
    assert_eq!(output.exit_code, 7);
    assert!(!output.timed_out);
}

#[test]
fn test_pty_timeout_enforced_and_collects_partial_output() {
    let dir = tempfile::tempdir().expect("tempdir");
    let started = Instant::now();
    let output = run_shell_command_with_pty_blocking(
        dir.path(),
        "printf 'before sleep\\n'; printf 'err before\\n' >&2; sleep 5; printf 'after\\n'",
        Duration::from_millis(80),
        4096,
    )
    .expect("pty timeout returns output struct");

    assert!(
        started.elapsed() < Duration::from_secs(2),
        "timeout must return promptly without waiting for sleep"
    );
    assert!(output.timed_out);
    assert_eq!(output.exit_code, -1);
    assert!(
        output.stdout.contains("before sleep"),
        "stdout so far should be retained: {:?}",
        output.stdout
    );
    assert!(
        !output.stdout.contains("after"),
        "output after sleep must not appear: {:?}",
        output.stdout
    );
    assert!(
        output.stderr.contains("err before"),
        "stderr so far should be retained: {:?}",
        output.stderr
    );
}

#[test]
fn test_pty_utf8_safe_truncation_and_large_output_no_deadlock() {
    let dir = tempfile::tempdir().expect("tempdir");
    let output = run_shell_command_with_pty_blocking(
        dir.path(),
        "printf 'ab🦀cd'; printf 'xy🦀zw' >&2",
        Duration::from_secs(5),
        4,
    )
    .expect("pty truncated command runs");

    assert_eq!(output.stdout, "ab\n...[truncated]");
    assert_eq!(output.stderr, "xy\n...[truncated]");
    assert_eq!(output.exit_code, 0);
    assert!(!output.timed_out);

    let crlf_fit = run_shell_command_with_pty_blocking(
        dir.path(),
        "printf 'hello\\n'",
        Duration::from_secs(5),
        6,
    )
    .expect("normalized newline fits within exact cap");
    assert_eq!(crlf_fit.stdout, "hello\n");

    let large = run_shell_command_with_pty_blocking(
        dir.path(),
        "awk 'BEGIN { for (i = 0; i < 20000; i++) printf \"0123456789\" }'",
        Duration::from_secs(5),
        32,
    )
    .expect("pty large output finishes cleanly");
    assert_eq!(large.exit_code, 0);
    assert!(!large.timed_out);
    assert_eq!(
        large.stdout,
        "01234567890123456789012345678901\n...[truncated]"
    );
}

#[test]
fn test_pty_sets_color_env_and_ls_emits_ansi_on_pty_but_not_pipe() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir(dir.path().join("subdir")).expect("mkdir");
    std::fs::write(dir.path().join("file.txt"), "hello").expect("write");

    let env_out = run_shell_command_with_pty_blocking(
        dir.path(),
        "printf '%s|%s|%s|%s|%s|%s|%s|%s|%s\\n' \"$TERM\" \"$COLORTERM\" \"$GREIN\" \"$CLICOLOR\" \"$CLICOLOR_FORCE\" \"$FORCE_COLOR\" \"$CARGO_TERM_COLOR\" \"$GIT_PAGER\" \"$PAGER\"; test -n \"$LS_COLORS\" && echo has_ls_colors; test -n \"$LSCOLORS\" && echo has_macos_lscolors; test -t 1 && echo is_tty || echo not_tty",
        Duration::from_secs(5),
        4096,
    )
    .expect("env command runs");
    assert_eq!(env_out.exit_code, 0);
    assert!(
        env_out
            .stdout
            .contains("xterm-256color|truecolor|1|1||1|always|cat|cat"),
        "unexpected env output: {:?}",
        env_out.stdout
    );
    assert!(env_out.stdout.contains("has_ls_colors"));
    #[cfg(target_os = "macos")]
    assert!(env_out.stdout.contains("has_macos_lscolors"));

    let is_tty = env_out.stdout.lines().any(|l| l == "is_tty");
    let ls_out = run_shell_command_with_pty_blocking(
        dir.path(),
        "ls -latr",
        Duration::from_secs(5),
        8192,
    )
    .expect("ls runs");
    assert_eq!(ls_out.exit_code, 0);
    assert!(ls_out.stdout.contains("subdir"));
    assert!(ls_out.stdout.contains("file.txt"));
    if is_tty {
        assert!(
            ls_out.stdout.contains("\x1b["),
            "ls -latr on PTY should emit ANSI color sequences: {:?}",
            ls_out.stdout
        );
    }

    let cat_piped = run_shell_command_with_pty_blocking(
        dir.path(),
        "ls -1 | cat",
        Duration::from_secs(5),
        4096,
    )
    .expect("ls | cat runs");
    assert_eq!(cat_piped.exit_code, 0);
    assert!(
        !cat_piped.stdout.contains("\x1b["),
        "ls | cat had ANSI: {:?}",
        cat_piped.stdout
    );
    assert!(cat_piped.stdout.contains("subdir"));
    assert!(cat_piped.stdout.contains("file.txt"));

    let piped_out = run_shell_command_with_pty_blocking(
        dir.path(),
        "ls -1 | wc -l",
        Duration::from_secs(5),
        4096,
    )
    .expect("piped ls runs");
    assert_eq!(piped_out.exit_code, 0);
    assert!(!piped_out.stdout.contains("\x1b["));
    assert_eq!(piped_out.stdout.trim(), "2");

    let pipe_fallback = run_shell_command_with_color_pipes(
        dir.path(),
        "printf '%s|%s|%s|%s|%s|%s' \"$TERM\" \"$COLORTERM\" \"$GREIN\" \"$CLICOLOR\" \"$CLICOLOR_FORCE\" \"$FORCE_COLOR\"",
        Duration::from_secs(5),
        1024,
    )
    .expect("color pipes fallback runs");
    assert_eq!(
        pipe_fallback.stdout,
        "xterm-256color|truecolor|1|1|1|1"
    );
}

#[test]
fn test_is_posix_shell_and_build_pty_shell_script() {
    for shell in [
        "sh",
        "bash",
        "zsh",
        "dash",
        "ash",
        "ksh",
        "mksh",
        "/bin/zsh",
        "/usr/local/bin/BASH",
    ] {
        assert!(is_posix_shell(shell), "expected POSIX shell: {shell}");
    }
    for shell in ["/usr/bin/fish", "fish", "nushell", "pwsh", "csh", "tcsh", "", "/"] {
        assert!(!is_posix_shell(shell), "expected non-POSIX shell: {shell}");
    }

    assert_eq!(
        build_pty_shell_script("/usr/bin/fish", "ls | cat"),
        "ls | cat"
    );
    let sh_script = build_pty_shell_script("/bin/sh", "echo hi");
    assert!(sh_script.ends_with("; echo hi"));
    #[cfg(target_os = "linux")]
    assert!(sh_script.contains("ls() { command ls --color=auto \"$@\"; }"));
    #[cfg(target_os = "macos")]
    assert!(!sh_script.contains("ls() {"));
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    assert!(sh_script.contains("grep() { command grep --color=auto \"$@\"; }"));

    let zsh_script = build_pty_shell_script("/bin/zsh", "echo hi");
    assert!(zsh_script.ends_with("; echo hi"));
    assert!(!zsh_script.contains("ls() {"));
    assert!(!zsh_script.contains("grep() {"));
    #[cfg(target_os = "linux")]
    assert!(zsh_script.contains("function ls { command ls --color=auto \"$@\"; }"));
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    assert!(zsh_script.contains("function grep { command grep --color=auto \"$@\"; }"));
}

#[test]
fn test_build_pty_shell_script_with_options_and_shell_args() {
    assert_eq!(shell_command_args("/bin/zsh", true), &["-i", "+m", "-o", "no_zle", "-c"]);
    assert_eq!(shell_command_args("/bin/zsh", false), &["-c"]);
    assert_eq!(shell_command_args("/bin/bash", true), &["-i", "+m", "-c"]);
    assert_eq!(shell_command_args("/bin/bash", false), &["-c"]);
    assert_eq!(shell_command_args("/bin/sh", true), &["-c"]);
    assert_eq!(shell_command_args("/bin/sh", false), &["-c"]);
    assert_eq!(shell_command_args("/usr/bin/fish", true), &["-i", "-c"]);
    assert_eq!(shell_command_args("/usr/bin/fish", false), &["-c"]);
    assert_eq!(shell_command_args("nushell", true), &["-c"]);

    assert_eq!(
        build_pty_shell_script_with_options("/bin/sh", "echo hi", None, false),
        build_pty_shell_script("/bin/sh", "echo hi")
    );
    assert_eq!(
        build_pty_shell_script_with_options("/usr/bin/fish", "echo 'hi'", Some(Path::new("/tmp/rc")), true),
        "echo 'hi'"
    );

    let zsh_interactive =
        build_pty_shell_script_with_options("/bin/zsh", "echo 'hi'", None, true);
    assert!(zsh_interactive.contains("setopt aliases"));
    assert!(zsh_interactive.ends_with("eval \" echo 'hi'\""));
    assert!(!zsh_interactive.contains("eval --"));
    assert!(!zsh_interactive.contains("ls() {"));

    let bash_rc = build_pty_shell_script_with_options(
        "/bin/bash",
        "my_alias",
        Some(Path::new("/tmp/it's/shellrc")),
        false,
    );
    assert!(bash_rc.contains(". \"/tmp/it's/shellrc\""));
    assert!(bash_rc.contains("shopt -s expand_aliases"));
    assert!(bash_rc.ends_with("eval ' my_alias'"));
    assert!(!bash_rc.contains("eval --"));

    let sh_rc = build_pty_shell_script_with_options(
        "/bin/sh",
        "my_fn",
        Some(Path::new("local.rc")),
        false,
    );
    assert!(sh_rc.contains(". ./local.rc"));
    assert!(!sh_rc.contains("shopt"));
    assert!(!sh_rc.contains("setopt"));
    assert!(sh_rc.ends_with("eval ' my_fn'"));
    assert!(!sh_rc.contains("eval --"));

    let leading_dash = build_pty_shell_script_with_options(
        "/bin/sh",
        "-n; printf -- -ok",
        Some(Path::new("local.rc")),
        false,
    );
    assert!(leading_dash.ends_with("eval ' -n; printf -- -ok'"));
    assert!(!leading_dash.contains("eval --"));

    let bash_auto = build_pty_shell_script_with_options("/bin/bash", "g update", None, false);
    assert!(bash_auto.contains("shopt -s expand_aliases"));
    assert!(!bash_auto.contains("ls() {"));
    assert!(bash_auto.ends_with("eval ' g update'"));
}

#[test]
fn test_should_auto_enable_interactive() {
    for cmd in ["g update", "  VAR=1 g update", "FOO='a b' BAR=2 g update", "grein_missing_alias_xyz --help"] {
        assert!(should_auto_enable_interactive(cmd), "expected true for {cmd:?}");
    }
    for cmd in [
        "", "   \t\n ", "VAR=1", "VAR='hello world'", "cd /tmp", "export FOO=1", "echo hi",
        "printf '%s' ok", "[[ 1 -eq 1 ]]", "[ -f Cargo.toml ]", "( exec < /dev/tty )", "(exec cat)",
        "{ echo hi; }", "if true; then echo ok; fi", "source ~/.bashrc", ". ./env", "/bin/echo hi",
        "./foo", "../bin/bar", "ls -la", "sh -c true",
    ] {
        assert!(!should_auto_enable_interactive(cmd), "expected false for {cmd:?}");
    }
}

#[test]
fn test_resolve_default_shellrc_path_from_env_precedence() {
    assert_eq!(
        resolve_default_shellrc_path_from_env(Some("/xdg/cfg"), Some("/home/u")),
        Some(PathBuf::from("/xdg/cfg/grein/shellrc"))
    );
    assert_eq!(
        resolve_default_shellrc_path_from_env(Some("  "), Some("/home/u")),
        Some(PathBuf::from("/home/u/.config/grein/shellrc"))
    );
    assert_eq!(
        resolve_default_shellrc_path_from_env(None, Some("/home/u")),
        Some(PathBuf::from("/home/u/.config/grein/shellrc"))
    );
    assert_eq!(resolve_default_shellrc_path_from_env(None, Some(" ")), None);
    assert_eq!(resolve_default_shellrc_path_from_env(None, None), None);
}

#[cfg(unix)]
#[test]
fn test_pty_and_pipe_scrub_terminal_env_vars_isolated() {
    const FLAG: &str = "GREIN_SHELL_ENV_SUBPROCESS";
    if std::env::var_os(FLAG).is_none() {
        let exe = std::env::current_exe().expect("test binary");
        let mut cmd = Command::new(exe);
        cmd.arg("--exact")
            .arg("shell::tests::test_pty_and_pipe_scrub_terminal_env_vars_isolated")
            .arg("--nocapture")
            .env(FLAG, "1")
            .env("CLICOLOR_FORCE", "1")
            .env("GREIN_KEEP_TEST", "yes");
        for &var in crate::pty_session::unix::SCRUBBED_TERMINAL_ENV_VARS {
            cmd.env(var, format!("outer_{var}"));
        }
        let out = cmd.output().expect("run isolated test");
        assert!(
            out.status.success(),
            "isolated test failed: {}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        return;
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let mut script = String::new();
    for &var in crate::pty_session::unix::SCRUBBED_TERMINAL_ENV_VARS {
        script.push_str(&format!(
            "eval \"v=\\${{{var}+SET}}\"; printf '{var}=%s\\n' \"${{v:-UNSET}}\"; "
        ));
    }
    script.push_str(
        "printf 'KEEP=%s|TERM=%s|COLORTERM=%s|GREIN=%s|CF=%s\\n' \"$GREIN_KEEP_TEST\" \"$TERM\" \"$COLORTERM\" \"$GREIN\" \"${CLICOLOR_FORCE:-UNSET}\"",
    );

    let pty_out = run_shell_command_with_pty_and_shell_blocking(
        dir.path(),
        &script,
        Duration::from_secs(5),
        8192,
        Some("/bin/sh"),
    )
    .expect("pty env check");
    let pipe_out = run_pipe_command(
        dir.path(),
        &script,
        Duration::from_secs(5),
        8192,
        Some("/bin/sh"),
        true,
    )
    .expect("pipe env check");

    for (label, out, expected_cf) in [
        ("pty", &pty_out, "UNSET"),
        ("pipe", &pipe_out, "1"),
    ] {
        assert_eq!(out.exit_code, 0, "{label} failed: {}", out.stderr);
        for &var in crate::pty_session::unix::SCRUBBED_TERMINAL_ENV_VARS {
            let needle = format!("{var}=UNSET");
            assert!(
                out.stdout.lines().any(|l| l.trim() == needle),
                "{label} did not scrub {var}: {:?}",
                out.stdout
            );
        }
        let expected_tail =
            format!("KEEP=yes|TERM=xterm-256color|COLORTERM=truecolor|GREIN=1|CF={expected_cf}");
        assert!(
            out.stdout.lines().any(|l| l.trim() == expected_tail),
            "{label} env mismatch: {:?}",
            out.stdout
        );
    }
}

#[cfg(unix)]
#[test]
fn test_pipe_command_session_isolation_signal_exit_and_grandchild_kill() {
    let dir = tempfile::tempdir().expect("tempdir");
    let parent_sid = unsafe { libc::getsid(0) };

    let sig = run_pipe_command(
        dir.path(),
        "kill -9 $$",
        Duration::from_secs(5),
        1024,
        Some("/bin/sh"),
        false,
    )
    .expect("pipe kill -9");
    assert!(!sig.timed_out);
    assert_eq!(sig.exit_code, 137);

    let tty = run_pipe_command(
        dir.path(),
        "( exec < /dev/tty ) 2>/dev/null && echo HAS_TTY || echo NO_TTY",
        Duration::from_secs(5),
        1024,
        Some("/bin/sh"),
        false,
    )
    .expect("pipe tty check");
    assert_eq!(tty.stdout.trim(), "NO_TTY");
    assert_ne!(parent_sid, 0);

    let timeout_out = run_pipe_command(
        dir.path(),
        "sleep 30 & printf 'GC=%s\\n' \"$!\"; wait",
        Duration::from_millis(250),
        4096,
        Some("/bin/sh"),
        false,
    )
    .expect("pipe timeout");
    assert!(timeout_out.timed_out);
    assert_eq!(timeout_out.exit_code, -1);
    let gc_pid: libc::pid_t = timeout_out
        .stdout
        .lines()
        .find_map(|l| l.strip_prefix("GC="))
        .expect("gc pid")
        .trim()
        .parse()
        .expect("valid pid");
    let deadline = Instant::now() + Duration::from_millis(500);
    loop {
        let rc = unsafe { libc::kill(gc_pid, 0) };
        if rc == -1 && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
            break;
        }
        assert!(Instant::now() < deadline, "grandchild {gc_pid} survived");
        thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(unix)]
#[test]
fn test_pty_sets_grein_bang_and_sources_explicit_rc_file_aliases_and_functions() {
    let dir = tempfile::tempdir().expect("tempdir");
    let rc_path = dir.path().join("custom.rc");
    std::fs::write(
        &rc_path,
        "alias rc_greet='printf \"RC_ALIAS:%s:%s\\n\" \"$GREIN\" \"$GREIN_BANG\"'\nrc_fn() { printf 'RC_FN:%s:%s\\n' \"$1\" \"$GREIN_BANG\"; }\nalias ls='printf \"RC_LS:%s\\n\"'\n",
    )
    .expect("write rc");

    let missing_rc = dir.path().join("does-not-exist.rc");
    let missing_opts = ShellExecOptions {
        interactive: false,
        rc_file: Some(missing_rc),
    };
    let bang_out = run_shell_command_with_pty_and_options_blocking(
        dir.path(),
        "printf 'GREIN=%s|BANG=%s\\n' \"$GREIN\" \"$GREIN_BANG\"",
        Duration::from_secs(5),
        4096,
        Some("/bin/sh"),
        &missing_opts,
    )
    .expect("missing explicit rc still runs");
    assert_eq!(bang_out.exit_code, 0, "stderr: {}", bang_out.stderr);
    assert_eq!(bang_out.stdout.trim(), "GREIN=1|BANG=1");

    for shell in ["/bin/sh", "/bin/bash"] {
        if !Path::new(shell).exists() {
            continue;
        }
        let opts = ShellExecOptions {
            interactive: false,
            rc_file: Some(rc_path.clone()),
        };
        let out = run_shell_command_with_pty_and_options_blocking(
            dir.path(),
            "rc_greet && rc_fn 'hello' && ls world; exit 4",
            Duration::from_secs(5),
            4096,
            Some(shell),
            &opts,
        )
        .expect("rc command runs");
        assert_eq!(out.exit_code, 4, "{shell} stderr: {}", out.stderr);
        assert!(
            out.stdout.contains("RC_ALIAS:1:1"),
            "{shell} missing alias output: {:?}",
            out.stdout
        );
        assert!(
            out.stdout.contains("RC_FN:hello:1"),
            "{shell} missing fn output: {:?}",
            out.stdout
        );
        assert!(
            out.stdout.contains("RC_LS:world"),
            "{shell} missing ls alias override: {:?}",
            out.stdout
        );
    }
}

#[cfg(unix)]
#[test]
fn test_pty_zsh_interactive_zshrc_collision_and_xdg_shellrc_isolated() {
    let Some(zsh_bin) = [
        "/run/current-system/sw/bin/zsh",
        "/bin/zsh",
        "/usr/bin/zsh",
    ]
    .into_iter()
    .find(|p| Path::new(p).exists()) else {
        return;
    };

    const FLAG: &str = "GREIN_ZSH_RC_SUBPROCESS";
    let dir = tempfile::tempdir().expect("tempdir");
    if std::env::var_os(FLAG).is_none() {
        let zdotdir = dir.path().join("zdot");
        let xdg_cfg = dir.path().join("xdg_config");
        std::fs::create_dir_all(&zdotdir).expect("mkdir zdot");
        std::fs::create_dir_all(xdg_cfg.join("grein")).expect("mkdir xdg");
        std::fs::write(
            zdotdir.join(".zshrc"),
            "alias ls='printf \"ZSHRC_LS:%s\\n\"'\nalias grep='printf \"ZSHRC_GREP:%s\\n\"'\nalias zsh_only='printf \"FROM_ZSHRC:%s\\n\" \"$GREIN_BANG\"'\n",
        )
        .expect("write .zshrc");
        std::fs::write(
            xdg_cfg.join("grein/shellrc"),
            "alias rc_alias='printf \"FROM_SHELLRC:%s\\n\" \"$GREIN_BANG\"'\nrc_fn() { printf 'SHELLRC_FN:%s\\n' \"$1\"; }\n",
        )
        .expect("write shellrc");

        let exe = std::env::current_exe().expect("test binary");
        let out = Command::new(exe)
            .arg("--exact")
            .arg("shell::tests::test_pty_zsh_interactive_zshrc_collision_and_xdg_shellrc_isolated")
            .arg("--nocapture")
            .env(FLAG, zsh_bin)
            .env("ZDOTDIR", &zdotdir)
            .env("XDG_CONFIG_HOME", &xdg_cfg)
            .env("HOME", dir.path())
            .output()
            .expect("run isolated zsh test");
        assert!(
            out.status.success(),
            "isolated zsh test failed: {}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        return;
    }

    let zsh_path = std::env::var(FLAG).expect("zsh path");
    let interactive_opts = ShellExecOptions {
        interactive: true,
        rc_file: None,
    };
    let out = run_shell_command_with_pty_and_options_blocking(
        dir.path(),
        "zsh_only && rc_alias && rc_fn arg1 && ls item && grep pat",
        Duration::from_secs(5),
        4096,
        Some(&zsh_path),
        &interactive_opts,
    )
    .expect("interactive zsh runs");
    assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
    assert!(
        !out.stderr.contains("defining function based on alias"),
        "alias collision occurred: {}",
        out.stderr
    );
    assert!(
        out.stderr.trim().is_empty(),
        "unexpected zsh interactive stderr: {:?}",
        out.stderr
    );
    assert!(out.stdout.contains("FROM_ZSHRC:1"), "stdout: {:?}", out.stdout);
    assert!(out.stdout.contains("FROM_SHELLRC:1"), "stdout: {:?}", out.stdout);
    assert!(out.stdout.contains("SHELLRC_FN:arg1"), "stdout: {:?}", out.stdout);
    assert!(out.stdout.contains("ZSHRC_LS:item"), "stdout: {:?}", out.stdout);
    assert!(out.stdout.contains("ZSHRC_GREP:pat"), "stdout: {:?}", out.stdout);

    let non_interactive_opts = ShellExecOptions::default();
    let non_int_out = run_shell_command_with_pty_and_options_blocking(
        dir.path(),
        "rc_alias && printf 'BANG=%s\\n' \"$GREIN_BANG\"",
        Duration::from_secs(5),
        4096,
        Some(&zsh_path),
        &non_interactive_opts,
    )
    .expect("non-interactive zsh with shellrc runs");
    assert_eq!(non_int_out.exit_code, 0, "stderr: {}", non_int_out.stderr);
    assert!(non_int_out.stdout.contains("FROM_SHELLRC:1"));
    assert!(non_int_out.stdout.contains("BANG=1"));
}

#[cfg(unix)]
#[test]
fn test_pty_home_config_shellrc_and_relative_rc_file_isolated() {
    const FLAG: &str = "GREIN_HOME_SHELLRC_SUBPROCESS";
    let dir = tempfile::tempdir().expect("tempdir");
    if std::env::var_os(FLAG).is_none() {
        let home_dir = dir.path().join("home");
        std::fs::create_dir_all(home_dir.join(".config/grein")).expect("mkdir .config/grein");
        std::fs::write(
            home_dir.join(".config/grein/shellrc"),
            "home_rc_fn() { printf 'HOME_RC:%s\\n' \"$GREIN_BANG\"; }\n",
        )
        .expect("write home shellrc");

        let exe = std::env::current_exe().expect("test binary");
        let out = Command::new(exe)
            .arg("--exact")
            .arg("shell::tests::test_pty_home_config_shellrc_and_relative_rc_file_isolated")
            .arg("--nocapture")
            .env(FLAG, "1")
            .env_remove("XDG_CONFIG_HOME")
            .env("HOME", &home_dir)
            .output()
            .expect("run isolated home shellrc test");
        assert!(
            out.status.success(),
            "isolated home shellrc test failed: {}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        return;
    }

    let home_out = run_shell_command_with_pty_and_options_blocking(
        dir.path(),
        "home_rc_fn",
        Duration::from_secs(5),
        4096,
        Some("/bin/sh"),
        &ShellExecOptions::default(),
    )
    .expect("home shellrc runs");
    assert_eq!(home_out.exit_code, 0, "stderr: {}", home_out.stderr);
    assert_eq!(home_out.stdout.trim(), "HOME_RC:1");

    std::fs::write(
        dir.path().join("rel.rc"),
        "rel_fn() { printf 'REL_RC:%s\\n' \"$GREIN_BANG\"; }\n",
    )
    .expect("write rel.rc");
    let rel_opts = ShellExecOptions {
        interactive: false,
        rc_file: Some(PathBuf::from("rel.rc")),
    };
    let rel_out = run_shell_command_with_pty_and_options_blocking(
        dir.path(),
        "rel_fn",
        Duration::from_secs(5),
        4096,
        Some("/bin/sh"),
        &rel_opts,
    )
    .expect("relative rc runs");
    assert_eq!(rel_out.exit_code, 0, "stderr: {}", rel_out.stderr);
    assert_eq!(rel_out.stdout.trim(), "REL_RC:1");
}

#[cfg(unix)]
#[test]
fn test_pty_sh_eval_handles_leading_dash_command_without_double_dash() {
    use std::io::Write;

    let dir = tempfile::tempdir().expect("tempdir");
    let bin_dir = dir.path().join("bin");
    std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
    let dash_cmd = bin_dir.join("-dashcmd");
    let dash_cmd_str = dash_cmd.to_string_lossy().into_owned();
    let mut child = Command::new("/bin/sh")
        .args(["-c", "cat > \"$1\" && chmod 0755 \"$1\"", "sh", &dash_cmd_str])
        .stdin(Stdio::piped())
        .spawn()
        .expect("spawn helper sh to create -dashcmd");
    let mut stdin = child.stdin.take().expect("piped stdin");
    stdin
        .write_all(b"#!/bin/sh\nprintf -- -ok\n")
        .expect("write -dashcmd script");
    drop(stdin);
    let status = child.wait().expect("wait helper sh");
    assert!(status.success(), "helper sh failed with {status}");

    let rc_path = dir.path().join("dash.rc");
    std::fs::write(
        &rc_path,
        format!("PATH={}:$PATH\n", posix_single_quote(&bin_dir.to_string_lossy())),
    )
    .expect("write dash.rc");

    let rc_opts = ShellExecOptions {
        interactive: false,
        rc_file: Some(rc_path),
    };
    let dash_out = run_shell_command_with_pty_and_options_blocking(
        dir.path(),
        "-dashcmd",
        Duration::from_secs(5),
        4096,
        Some("/bin/sh"),
        &rc_opts,
    )
    .expect("leading dash command runs under /bin/sh");
    assert_eq!(dash_out.exit_code, 0, "stderr: {}", dash_out.stderr);
    assert_eq!(dash_out.stdout.trim(), "-ok");

    let interactive_opts = ShellExecOptions {
        interactive: true,
        rc_file: None,
    };
    let printf_out = run_shell_command_with_pty_and_options_blocking(
        dir.path(),
        "printf -- -ok",
        Duration::from_secs(5),
        4096,
        Some("/bin/sh"),
        &interactive_opts,
    )
    .expect("printf -- -ok runs under /bin/sh");
    assert_eq!(printf_out.exit_code, 0, "stderr: {}", printf_out.stderr);
    assert_eq!(printf_out.stdout.trim(), "-ok");
}

#[cfg(unix)]
#[test]
fn test_pty_collapses_50_ticks_of_colored_csi_cpl_progress_bars() {
    let dir = tempfile::tempdir().expect("tempdir");
    let script = concat!(
        "awk 'BEGIN {",
        "  for (i = 1; i <= 50; i++) {",
        "    if (i > 1) printf \"\\033[3F\\033[J\";",
        "    printf \"\\033[32mTick %d\\033[0m\\n\", i;",
        "    printf \"\\033[33mBar  %d\\033[0m\\n\", i;",
        "    printf \"\\033[36mDone %d\\033[0m\\n\", i;",
        "  }",
        "}'"
    );
    let out = run_shell_command_with_pty_blocking(
        dir.path(),
        script,
        Duration::from_secs(5),
        65536,
    )
    .expect("50-tick progress command runs");

    assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
    assert!(!out.timed_out);
    assert!(out.stdout.contains("Tick 50"), "stdout: {:?}", out.stdout);
    assert!(out.stdout.contains("Bar  50"), "stdout: {:?}", out.stdout);
    assert!(out.stdout.contains("Done 50"), "stdout: {:?}", out.stdout);
    assert!(!out.stdout.contains("Tick 1\n"), "stale tick 1 leaked: {:?}", out.stdout);
    assert!(!out.stdout.contains("Tick 49"), "stale tick 49 leaked: {:?}", out.stdout);
    assert!(out.stdout.contains("\x1b["), "expected SGR color preserved: {:?}", out.stdout);
    assert!(out.stdout.contains("\x1b[0m"), "expected SGR reset: {:?}", out.stdout);
    assert!(out.stdout.len() < 512, "expected compact collapsed output, got {} bytes", out.stdout.len());
    assert!(!out.stdout.contains("...[truncated]"));
}

#[test]
fn test_shlex_quoter_quotes_metacharacters_and_sanitizes_nul() {
    let quoter: &dyn ShellQuoter = &ShlexQuoter;
    assert_eq!(quoter.quote(""), "''");
    assert_eq!(quoter.quote("plain"), "plain");
    assert_eq!(quoter.quote("a b"), "'a b'");
    assert_eq!(quoter.quote("a\0b"), "ab");
    assert_eq!(quoter.quote("\0"), "''");
}

#[cfg(unix)]
#[test]
fn test_bash_auto_interactive_pipe_mode_isolated() {
    let Some(bash_bin) = std::env::var_os("PATH")
        .and_then(|p| std::env::split_paths(&p).map(|d| d.join("bash")).find(|c| c.is_file()))
    else {
        return;
    };
    const FLAG: &str = "GREIN_BASH_AUTO_PIPE_SUBPROCESS";
    let dir = tempfile::tempdir().expect("tempdir");
    if std::env::var_os(FLAG).is_none() {
        let home_dir = dir.path().join("home");
        std::fs::create_dir_all(&home_dir).expect("mkdir home");
        std::fs::write(home_dir.join(".bashrc"), "case $- in *i*) ;; *) return;; esac\nalias g='echo GIT_OK'\nalias ls='echo BASHRC_LS'\n").expect("write .bashrc");
        let out = Command::new(std::env::current_exe().expect("test binary"))
            .args(["--exact", "shell::tests::test_bash_auto_interactive_pipe_mode_isolated", "--nocapture"])
            .env(FLAG, &bash_bin).env("HOME", &home_dir).env_remove("XDG_CONFIG_HOME").env_remove("BASH_ENV")
            .output().expect("run isolated bash pipe test");
        assert!(out.status.success(), "{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        return;
    }
    let bash_path = std::env::var(FLAG).expect("bash path");
    let opts = ShellExecOptions::default();
    let pipe_out = run_pipe_command_with_options(dir.path(), "g update", Duration::from_secs(5), 4096, Some(&bash_path), true, Some(&opts)).expect("pipe bash alias runs");
    assert_eq!(pipe_out.exit_code, 0, "pipe stderr: {}", pipe_out.stderr);
    assert_eq!(pipe_out.stdout.trim(), "GIT_OK update");
    assert!(pipe_out.stderr.trim().is_empty(), "pipe stderr: {:?}", pipe_out.stderr);
    let unknown = run_pipe_command_with_options(dir.path(), "grein_unknown_cmd_no_such_alias_9876", Duration::from_secs(5), 4096, Some(&bash_path), true, Some(&opts)).expect("unknown command runs");
    assert_eq!(unknown.exit_code, 127, "stderr: {}", unknown.stderr);
}
