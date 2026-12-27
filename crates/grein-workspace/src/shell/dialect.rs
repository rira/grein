use std::path::{Path, PathBuf};
use std::process::Command;

use super::exec::{ShellExecEnv, ShellExecOptions};

const DEFAULT_LS_COLORS: &str =
    "di=01;34:ln=01;36:pi=33:so=01;35:bd=01;33:cd=01;33:or=01;31:ex=01;32:";
#[cfg(target_os = "macos")]
const DEFAULT_MACOS_LSCOLORS: &str = "ExFxBxDxCxegedabagacad";

pub(super) fn resolve_shell(shell_override: Option<&str>, env: &ShellExecEnv) -> String {
    if let Some(shell) = shell_override.filter(|s| !s.trim().is_empty()) {
        return shell.to_string();
    }
    if let Some(shell) = env.resolve("SHELL").filter(|s| !s.trim().is_empty()) {
        return shell;
    }
    #[cfg(unix)]
    {
        "/bin/sh".to_string()
    }
    #[cfg(not(unix))]
    {
        "sh".to_string()
    }
}

fn shell_stem_lower(shell: &str) -> Option<String> {
    Path::new(shell.trim())
        .file_stem()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
}

pub(super) fn is_posix_shell(shell: &str) -> bool {
    let Some(stem) = shell_stem_lower(shell) else {
        return false;
    };
    matches!(
        stem.as_str(),
        "sh" | "bash" | "zsh" | "dash" | "ash" | "ksh" | "mksh"
    )
}

fn is_zsh_shell(shell: &str) -> bool {
    shell_stem_lower(shell).as_deref() == Some("zsh")
}

pub(super) fn is_bash_shell(shell: &str) -> bool {
    shell_stem_lower(shell).as_deref() == Some("bash")
}

pub(super) fn shell_command_args(shell: &str, interactive: bool) -> &'static [&'static str] {
    if !interactive {
        return &["-c"];
    }
    match shell_stem_lower(shell).as_deref() {
        Some("zsh") => &["-i", "+m", "-o", "no_zle", "-c"],
        Some("bash") => &["-i", "+m", "-c"],
        Some("fish") => &["-i", "-c"],
        _ => &["-c"],
    }
}

fn is_env_assignment(token: &str) -> bool {
    let Some((name, _)) = token.split_once('=') else {
        return false;
    };
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn is_shell_builtin_or_keyword(word: &str) -> bool {
    const BUILTINS: &[&str] = &[
        "cd",
        "echo",
        "export",
        "unset",
        "set",
        "eval",
        "exec",
        "exit",
        "source",
        ".",
        "test",
        "[",
        "[[",
        "if",
        "for",
        "while",
        "until",
        "case",
        "true",
        "false",
        "pwd",
        "printf",
        "read",
        "shift",
        "trap",
        "umask",
        "wait",
        "type",
        "command",
        "builtin",
        "alias",
        "unalias",
        "hash",
        "jobs",
        "fg",
        "bg",
        "kill",
        "local",
        "declare",
        "typeset",
        "readonly",
        "return",
        "break",
        "continue",
        "history",
        "ulimit",
        "times",
        "getopts",
        "pushd",
        "popd",
        "dirs",
        "shopt",
        "setopt",
        "unsetopt",
        "autoload",
        "emulate",
        "zmodload",
        "functions",
        "function",
        "time",
        "{",
        "(",
    ];
    BUILTINS.contains(&word)
}

pub(super) fn should_auto_enable_interactive_with_env(
    command: &str,
    env: &ShellExecEnv,
    cwd: &Path,
) -> bool {
    let Some(token) = shlex::Shlex::new(command).find(|tok| !is_env_assignment(tok)) else {
        return false;
    };
    let first_word = token
        .split([';', '|', '&', '<', '>', '(', ')', '{'])
        .next()
        .unwrap_or("");
    if first_word.is_empty() || first_word.contains('/') || is_shell_builtin_or_keyword(first_word)
    {
        return false;
    }
    let path_var = env.resolve("PATH").unwrap_or_default();
    which::which_in(first_word, Some(path_var.as_str()), cwd).is_err()
}

#[cfg(test)]
pub(super) fn should_auto_enable_interactive(command: &str) -> bool {
    should_auto_enable_interactive_with_env(command, &ShellExecEnv::default(), Path::new("."))
}

pub trait ShellQuoter: Send + Sync {
    fn quote(&self, input: &str) -> String;
}

pub(super) struct ShlexQuoter;

impl ShellQuoter for ShlexQuoter {
    fn quote(&self, input: &str) -> String {
        match shlex::try_quote(input) {
            Ok(quoted) => quoted.into_owned(),
            Err(_) => {
                let sanitized = input.replace('\0', "");
                shlex::try_quote(&sanitized)
                    .map(|q| q.into_owned())
                    .unwrap_or_else(|_| "''".to_string())
            }
        }
    }
}

pub(super) fn posix_single_quote(input: &str) -> String {
    ShlexQuoter.quote(input)
}

fn format_rc_source_path(rc_file: &Path) -> String {
    let raw = rc_file.to_string_lossy();
    if rc_file.is_relative() && !raw.contains('/') && !raw.contains('\\') {
        format!("./{raw}")
    } else {
        raw.into_owned()
    }
}

pub(super) fn resolve_default_shellrc_path_from_env(
    xdg_config_home: Option<&str>,
    home: Option<&str>,
) -> Option<PathBuf> {
    if let Some(xdg) = xdg_config_home.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(PathBuf::from(xdg).join("grein").join("shellrc"));
    }
    if let Some(home) = home.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(
            PathBuf::from(home)
                .join(".config")
                .join("grein")
                .join("shellrc"),
        );
    }
    None
}

pub(super) fn resolve_rc_file(
    cwd: &Path,
    options: &ShellExecOptions,
    env: &ShellExecEnv,
) -> Option<PathBuf> {
    if let Some(rc_path) = options.rc_file.as_deref() {
        let candidate = if rc_path.is_relative() {
            let cwd_candidate = cwd.join(rc_path);
            if cwd_candidate.is_file() {
                cwd_candidate
            } else if rc_path.is_file() {
                std::env::current_dir()
                    .map(|dir| dir.join(rc_path))
                    .unwrap_or_else(|_| rc_path.to_path_buf())
            } else {
                cwd_candidate
            }
        } else {
            rc_path.to_path_buf()
        };
        return candidate.is_file().then_some(candidate);
    }
    let xdg_config = env.resolve("XDG_CONFIG_HOME");
    let home = env.resolve("HOME");
    resolve_default_shellrc_path_from_env(xdg_config.as_deref(), home.as_deref())
        .filter(|path| path.is_file())
}

pub(super) fn apply_color_env(cmd: &mut Command, is_pty: bool, env: &ShellExecEnv) {
    #[cfg(unix)]
    for &var in crate::pty_session::unix::SCRUBBED_TERMINAL_ENV_VARS {
        cmd.env_remove(var);
    }
    cmd.env("TERM", "xterm-256color")
        .env("COLORTERM", "truecolor")
        .env("GREIN", "1")
        .env("GREIN_BANG", "1")
        .env("CLICOLOR", "1")
        .env("FORCE_COLOR", "1")
        .env("CARGO_TERM_COLOR", "always")
        .env("GIT_PAGER", "cat")
        .env("PAGER", "cat");
    if is_pty {
        cmd.env_remove("CLICOLOR_FORCE");
    } else {
        cmd.env("CLICOLOR_FORCE", "1");
    }
    if !env.has("LS_COLORS") {
        cmd.env("LS_COLORS", DEFAULT_LS_COLORS);
    }
    #[cfg(target_os = "macos")]
    if !env.has("LSCOLORS") {
        cmd.env("LSCOLORS", DEFAULT_MACOS_LSCOLORS);
    }
}

fn default_color_wrappers(shell: &str) -> &'static str {
    #[cfg(target_os = "linux")]
    {
        if is_zsh_shell(shell) || is_bash_shell(shell) {
            "function ls { command ls --color=auto \"$@\"; }; function grep { command grep --color=auto \"$@\"; }"
        } else {
            "ls() { command ls --color=auto \"$@\"; }; grep() { command grep --color=auto \"$@\"; }"
        }
    }
    #[cfg(target_os = "macos")]
    {
        if is_zsh_shell(shell) || is_bash_shell(shell) {
            "function grep { command grep --color=auto \"$@\"; }"
        } else {
            "grep() { command grep --color=auto \"$@\"; }"
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = shell;
        ""
    }
}

pub(super) fn build_pty_shell_script_with_options_and_env(
    shell: &str,
    command: &str,
    rc_file: Option<&Path>,
    interactive: bool,
    env: &ShellExecEnv,
    cwd: &Path,
) -> String {
    if !is_posix_shell(shell) {
        return command.to_string();
    }
    let interactive = interactive || should_auto_enable_interactive_with_env(command, env, cwd);
    let wrappers = default_color_wrappers(shell);
    if rc_file.is_none() && !interactive {
        if wrappers.is_empty() {
            return command.to_string();
        }
        return format!("{wrappers}; {command}");
    }
    let mut parts = Vec::new();
    if !wrappers.is_empty() {
        parts.push(wrappers.to_string());
    }
    if let Some(rc) = rc_file {
        parts.push(format!(
            ". {}",
            posix_single_quote(&format_rc_source_path(rc))
        ));
    }
    if is_zsh_shell(shell) {
        parts.push("setopt aliases".to_string());
    } else if is_bash_shell(shell) {
        parts.push("shopt -s expand_aliases".to_string());
    }
    let padded = format!(" {command}");
    parts.push(format!("eval {}", posix_single_quote(&padded)));
    parts.join("; ")
}

#[cfg(test)]
pub(super) fn build_pty_shell_script_with_options(
    shell: &str,
    command: &str,
    rc_file: Option<&Path>,
    interactive: bool,
) -> String {
    build_pty_shell_script_with_options_and_env(
        shell,
        command,
        rc_file,
        interactive,
        &ShellExecEnv::default(),
        Path::new("."),
    )
}

#[cfg(test)]
pub(super) fn build_pty_shell_script(shell: &str, command: &str) -> String {
    build_pty_shell_script_with_options(shell, command, None, false)
}

pub(super) fn strip_bash_job_control_warnings(stderr: String) -> String {
    let mut out = String::with_capacity(stderr.len());
    for line in stderr.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        let is_job_control_warn = trimmed.contains(": cannot set terminal process group")
            || trimmed.contains(": no job control in this shell");
        if !is_job_control_warn {
            out.push_str(line);
        }
    }
    out
}
