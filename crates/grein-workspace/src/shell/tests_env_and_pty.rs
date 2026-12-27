use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use super::dialect::{posix_single_quote, ShellQuoter, ShlexQuoter};
use super::exec::{run_pipe_command, run_pipe_command_with_config, PipeCommandConfig};
use super::*;

#[cfg(unix)]
#[test]
fn test_pty_and_pipe_scrub_terminal_env_vars_isolated() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut env = ShellExecEnv::default();
    env.set("CLICOLOR_FORCE", "1")
        .set("GREIN_KEEP_TEST", "yes")
        .remove("XDG_CONFIG_HOME")
        .set("HOME", dir.path().to_string_lossy().as_ref());
    for &var in crate::pty_session::unix::SCRUBBED_TERMINAL_ENV_VARS {
        env.set(var, format!("outer_{var}"));
    }

    let mut script = String::new();
    for &var in crate::pty_session::unix::SCRUBBED_TERMINAL_ENV_VARS {
        script.push_str(&format!(
            "eval \"v=\\${{{var}+SET}}\"; printf '{var}=%s\\n' \"${{v:-UNSET}}\"; "
        ));
    }
    script.push_str(
        "printf 'KEEP=%s|TERM=%s|COLORTERM=%s|GREIN=%s|CF=%s\\n' \"$GREIN_KEEP_TEST\" \"$TERM\" \"$COLORTERM\" \"$GREIN\" \"${CLICOLOR_FORCE:-UNSET}\"",
    );

    let pty_out = run_shell_command_with_pty_and_env_blocking(
        dir.path(),
        &script,
        Duration::from_secs(5),
        8192,
        Some("/bin/sh"),
        &ShellExecOptions::default(),
        &env,
    )
    .expect("pty env check");
    let pipe_out = run_pipe_command_with_config(
        dir.path(),
        &script,
        Duration::from_secs(5),
        8192,
        &PipeCommandConfig {
            shell_override: Some("/bin/sh"),
            with_color_env: true,
            options: None,
            env: &env,
        },
    )
    .expect("pipe env check");

    for (label, out, expected_cf) in [("pty", &pty_out, "UNSET"), ("pipe", &pipe_out, "1")] {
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
    let Some(zsh_bin) = ["/run/current-system/sw/bin/zsh", "/bin/zsh", "/usr/bin/zsh"]
        .into_iter()
        .find(|p| Path::new(p).exists())
    else {
        return;
    };

    let dir = tempfile::tempdir().expect("tempdir");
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

    let mut env = ShellExecEnv::default();
    env.set("ZDOTDIR", zdotdir.to_string_lossy().as_ref())
        .set("XDG_CONFIG_HOME", xdg_cfg.to_string_lossy().as_ref())
        .set("HOME", dir.path().to_string_lossy().as_ref());

    let interactive_opts = ShellExecOptions {
        interactive: true,
        rc_file: None,
    };
    let out = run_shell_command_with_pty_and_env_blocking(
        dir.path(),
        "zsh_only && rc_alias && rc_fn arg1 && ls item && grep pat",
        Duration::from_secs(5),
        4096,
        Some(zsh_bin),
        &interactive_opts,
        &env,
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
    assert!(
        out.stdout.contains("FROM_ZSHRC:1"),
        "stdout: {:?}",
        out.stdout
    );
    assert!(
        out.stdout.contains("FROM_SHELLRC:1"),
        "stdout: {:?}",
        out.stdout
    );
    assert!(
        out.stdout.contains("SHELLRC_FN:arg1"),
        "stdout: {:?}",
        out.stdout
    );
    assert!(
        out.stdout.contains("ZSHRC_LS:item"),
        "stdout: {:?}",
        out.stdout
    );
    assert!(
        out.stdout.contains("ZSHRC_GREP:pat"),
        "stdout: {:?}",
        out.stdout
    );

    let non_interactive_opts = ShellExecOptions::default();
    let non_int_out = run_shell_command_with_pty_and_env_blocking(
        dir.path(),
        "rc_alias && printf 'BANG=%s\\n' \"$GREIN_BANG\"",
        Duration::from_secs(5),
        4096,
        Some(zsh_bin),
        &non_interactive_opts,
        &env,
    )
    .expect("non-interactive zsh with shellrc runs");
    assert_eq!(non_int_out.exit_code, 0, "stderr: {}", non_int_out.stderr);
    assert!(non_int_out.stdout.contains("FROM_SHELLRC:1"));
    assert!(non_int_out.stdout.contains("BANG=1"));
}

#[cfg(unix)]
#[test]
fn test_pty_home_config_shellrc_and_relative_rc_file_isolated() {
    let dir = tempfile::tempdir().expect("tempdir");
    let home_dir = dir.path().join("home");
    std::fs::create_dir_all(home_dir.join(".config/grein")).expect("mkdir .config/grein");
    std::fs::write(
        home_dir.join(".config/grein/shellrc"),
        "home_rc_fn() { printf 'HOME_RC:%s\\n' \"$GREIN_BANG\"; }\n",
    )
    .expect("write home shellrc");

    let mut env = ShellExecEnv::default();
    env.remove("XDG_CONFIG_HOME")
        .set("HOME", home_dir.to_string_lossy().as_ref());

    let home_out = run_shell_command_with_pty_and_env_blocking(
        dir.path(),
        "home_rc_fn",
        Duration::from_secs(5),
        4096,
        Some("/bin/sh"),
        &ShellExecOptions::default(),
        &env,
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
    let rel_out = run_shell_command_with_pty_and_env_blocking(
        dir.path(),
        "rel_fn",
        Duration::from_secs(5),
        4096,
        Some("/bin/sh"),
        &rel_opts,
        &env,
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
        .args([
            "-c",
            "cat > \"$1\" && chmod 0755 \"$1\"",
            "sh",
            &dash_cmd_str,
        ])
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
        format!(
            "PATH={}:$PATH\n",
            posix_single_quote(&bin_dir.to_string_lossy())
        ),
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
    let out =
        run_shell_command_with_pty_blocking(dir.path(), script, Duration::from_secs(5), 65536)
            .expect("50-tick progress command runs");

    assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
    assert!(!out.timed_out);
    assert!(out.stdout.contains("Tick 50"), "stdout: {:?}", out.stdout);
    assert!(out.stdout.contains("Bar  50"), "stdout: {:?}", out.stdout);
    assert!(out.stdout.contains("Done 50"), "stdout: {:?}", out.stdout);
    assert!(
        !out.stdout.contains("Tick 1\n"),
        "stale tick 1 leaked: {:?}",
        out.stdout
    );
    assert!(
        !out.stdout.contains("Tick 49"),
        "stale tick 49 leaked: {:?}",
        out.stdout
    );
    assert!(
        out.stdout.contains("\x1b["),
        "expected SGR color preserved: {:?}",
        out.stdout
    );
    assert!(
        out.stdout.contains("\x1b[0m"),
        "expected SGR reset: {:?}",
        out.stdout
    );
    assert!(
        out.stdout.len() < 512,
        "expected compact collapsed output, got {} bytes",
        out.stdout.len()
    );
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
    let Some(bash_bin) = std::env::var_os("PATH").and_then(|p| {
        std::env::split_paths(&p)
            .map(|d| d.join("bash"))
            .find(|c| c.is_file())
    }) else {
        return;
    };
    let bash_path = bash_bin.to_string_lossy().into_owned();
    let dir = tempfile::tempdir().expect("tempdir");
    let home_dir = dir.path().join("home");
    std::fs::create_dir_all(&home_dir).expect("mkdir home");
    std::fs::write(
        home_dir.join(".bashrc"),
        "case $- in *i*) ;; *) return;; esac\nalias g='echo GIT_OK'\nalias ls='echo BASHRC_LS'\n",
    )
    .expect("write .bashrc");

    let mut env = ShellExecEnv::default();
    env.set("HOME", home_dir.to_string_lossy().as_ref())
        .remove("XDG_CONFIG_HOME")
        .remove("BASH_ENV");

    let opts = ShellExecOptions::default();
    let pipe_out = run_pipe_command_with_config(
        dir.path(),
        "g update",
        Duration::from_secs(5),
        4096,
        &PipeCommandConfig {
            shell_override: Some(&bash_path),
            with_color_env: true,
            options: Some(&opts),
            env: &env,
        },
    )
    .expect("pipe bash alias runs");
    assert_eq!(pipe_out.exit_code, 0, "pipe stderr: {}", pipe_out.stderr);
    assert_eq!(pipe_out.stdout.trim(), "GIT_OK update");
    assert!(
        pipe_out.stderr.trim().is_empty(),
        "pipe stderr: {:?}",
        pipe_out.stderr
    );

    let unknown = run_pipe_command_with_config(
        dir.path(),
        "grein_unknown_cmd_no_such_alias_9876",
        Duration::from_secs(5),
        4096,
        &PipeCommandConfig {
            shell_override: Some(&bash_path),
            with_color_env: true,
            options: Some(&opts),
            env: &env,
        },
    )
    .expect("unknown command runs");
    assert_eq!(unknown.exit_code, 127, "stderr: {}", unknown.stderr);
}

#[cfg(unix)]
#[test]
fn test_should_auto_enable_interactive_uses_shell_exec_env_path() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().expect("tempdir");
    let custom_bin_dir = dir.path().join("bin");
    std::fs::create_dir_all(&custom_bin_dir).expect("mkdir bin");
    let exe_name = "grein_test_only_env_cmd_xyz";
    let exe_path = custom_bin_dir.join(exe_name);
    std::fs::write(&exe_path, "#!/bin/sh\nexit 0\n").expect("write stub exe");
    std::fs::set_permissions(&exe_path, std::fs::Permissions::from_mode(0o755))
        .expect("chmod stub exe");

    let mut env_with_bin = ShellExecEnv::default();
    env_with_bin.set("PATH", custom_bin_dir.to_string_lossy().as_ref());
    assert!(
        !super::dialect::should_auto_enable_interactive_with_env(
            exe_name,
            &env_with_bin,
            dir.path()
        ),
        "command present in ShellExecEnv PATH should not force interactive mode"
    );

    let mut env_empty = ShellExecEnv::default();
    env_empty.set("PATH", "");
    assert!(
        super::dialect::should_auto_enable_interactive_with_env(exe_name, &env_empty, dir.path()),
        "command absent from ShellExecEnv PATH should enable interactive mode"
    );
}
