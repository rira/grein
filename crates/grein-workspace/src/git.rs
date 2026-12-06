use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const GIT_READONLY_TIMEOUT: Duration = Duration::from_secs(3);
const GIT_POLL_INTERVAL: Duration = Duration::from_millis(15);
const GIT_PIPE_READ_GRACE: Duration = Duration::from_millis(150);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitRepository {
    root: PathBuf,
}

impl GitRepository {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn discover(path: impl AsRef<Path>) -> Result<Self, GitError> {
        let mut current = path.as_ref().to_path_buf();
        loop {
            if current.join(".git").exists() {
                return Ok(Self { root: current });
            }
            if !current.pop() {
                return Err(GitError::NotFound);
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeResult {
    Success,
    Conflict { conflicting_files: Vec<String> },
}

#[derive(Debug)]
pub enum GitError {
    NotFound,
    CommandFailed(String),
}

impl std::fmt::Display for GitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => write!(f, "Git repository not found"),
            Self::CommandFailed(msg) => write!(f, "Git command failed: {msg}"),
        }
    }
}

impl std::error::Error for GitError {}

fn spawn_pipe_reader<R: Read + Send + 'static>(
    mut reader: R,
) -> mpsc::Receiver<io::Result<Vec<u8>>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let res = reader.read_to_end(&mut buf).map(|_| buf);
        let _ = tx.send(res);
    });
    rx
}

fn read_pipe_bounded(
    rx: Option<mpsc::Receiver<io::Result<Vec<u8>>>>,
    timeout: Duration,
) -> Result<Vec<u8>, GitError> {
    let Some(rx) = rx else {
        return Ok(Vec::new());
    };
    match rx.recv_timeout(timeout) {
        Ok(Ok(bytes)) => Ok(bytes),
        Ok(Err(err)) => Err(GitError::CommandFailed(err.to_string())),
        Err(mpsc::RecvTimeoutError::Timeout) => Err(GitError::CommandFailed(format!(
            "timed out draining command output after {}ms",
            timeout.as_millis()
        ))),
        Err(mpsc::RecvTimeoutError::Disconnected) => Ok(Vec::new()),
    }
}

pub(crate) fn run_command_with_timeout(
    mut cmd: Command,
    timeout: Duration,
) -> Result<String, GitError> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| GitError::CommandFailed(e.to_string()))?;
    let stdout_rx = child.stdout.take().map(spawn_pipe_reader);
    let stderr_rx = child.stderr.take().map(spawn_pipe_reader);

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                let now = Instant::now();
                if now >= deadline {
                    let _ = child.kill();
                    let reap_deadline = Instant::now() + GIT_PIPE_READ_GRACE;
                    while Instant::now() < reap_deadline {
                        match child.try_wait() {
                            Ok(Some(_)) | Err(_) => break,
                            Ok(None) => std::thread::sleep(Duration::from_millis(5)),
                        }
                    }
                    return Err(GitError::CommandFailed(format!(
                        "git command timed out after {}ms",
                        timeout.as_millis()
                    )));
                }
                std::thread::sleep(GIT_POLL_INTERVAL.min(deadline.saturating_duration_since(now)));
            }
            Err(err) => {
                let _ = child.kill();
                return Err(GitError::CommandFailed(err.to_string()));
            }
        }
    };

    let stderr_bytes = read_pipe_bounded(stderr_rx, Duration::from_millis(50)).unwrap_or_default();
    if !status.success() {
        let stderr = String::from_utf8_lossy(&stderr_bytes).trim().to_string();
        let detail = if stderr.is_empty() {
            format!("exit status: {status}")
        } else {
            stderr
        };
        return Err(GitError::CommandFailed(detail));
    }

    let stdout_bytes = read_pipe_bounded(stdout_rx, GIT_PIPE_READ_GRACE)?;
    Ok(String::from_utf8_lossy(&stdout_bytes).into_owned())
}

pub(crate) fn run_git_readonly_with_timeout(
    path: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<String, GitError> {
    if !path.is_dir() {
        return Err(GitError::CommandFailed(format!(
            "not a directory: {}",
            path.display()
        )));
    }

    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(path)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0");
    run_command_with_timeout(cmd, timeout)
}

pub(crate) fn run_git_readonly(path: &Path, args: &[&str]) -> Option<String> {
    run_git_readonly_with_timeout(path, args, GIT_READONLY_TIMEOUT).ok()
}

const SUPPORTED_REMOTE_SCHEMES: &[&str] = &["https://", "http://", "ssh://", "git://"];

pub fn parse_remote_org_repo(url: &str) -> Option<String> {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return None;
    }

    let raw_path = if let Some(rest) = strip_supported_scheme(trimmed) {
        let (authority, path) = rest.split_once('/')?;
        if !is_valid_url_authority(authority) {
            return None;
        }
        path
    } else {
        if trimmed.contains("://")
            || trimmed.starts_with('/')
            || trimmed.starts_with('.')
            || trimmed.starts_with('~')
            || trimmed.contains('\\')
        {
            return None;
        }
        let (authority, path) = trimmed.split_once(':')?;
        if !is_valid_scp_authority(authority) {
            return None;
        }
        path
    };

    normalize_org_repo_path(raw_path)
}

pub fn inspect_git_remote_org_repo(path: &Path) -> Option<String> {
    let raw = run_git_readonly(path, &["config", "--get", "remote.origin.url"])?;
    parse_remote_org_repo(&raw)
}

fn strip_supported_scheme(url: &str) -> Option<&str> {
    let scheme_end = url.find("://")?;
    let prefix = &url[..scheme_end + 3];
    SUPPORTED_REMOTE_SCHEMES
        .iter()
        .any(|scheme| prefix.eq_ignore_ascii_case(scheme))
        .then(|| &url[scheme_end + 3..])
}

fn is_valid_url_authority(authority: &str) -> bool {
    if authority.is_empty() {
        return false;
    }
    let host_port = match authority.rsplit_once('@') {
        Some((user, host_port)) => {
            if user.is_empty() {
                return false;
            }
            host_port
        }
        None => authority,
    };

    if let Some(after_bracket) = host_port.strip_prefix('[') {
        let Some((host, rest)) = after_bracket.split_once(']') else {
            return false;
        };
        if host.is_empty() {
            return false;
        }
        return match rest {
            "" => true,
            _ => rest
                .strip_prefix(':')
                .is_some_and(|port| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit())),
        };
    }

    let host = match host_port.split_once(':') {
        Some((host, port)) => {
            if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                return false;
            }
            host
        }
        None => host_port,
    };

    !host.is_empty() && host != "." && host != ".."
}

fn is_valid_scp_authority(authority: &str) -> bool {
    if authority.is_empty() || authority.contains('/') {
        return false;
    }
    let host = match authority.split_once('@') {
        Some((user, host)) => {
            if user.is_empty() || host.contains('@') {
                return false;
            }
            host
        }
        None => {
            if authority.len() <= 1 || authority.eq_ignore_ascii_case("file") {
                return false;
            }
            authority
        }
    };
    !host.is_empty() && host != "." && host != ".."
}

fn normalize_org_repo_path(raw_path: &str) -> Option<String> {
    let trimmed = raw_path.trim_matches('/');
    let without_git = trimmed.strip_suffix(".git").unwrap_or(trimmed);
    let clean = without_git.trim_end_matches('/');
    if clean.is_empty() {
        return None;
    }

    let invalid_segment = clean
        .split('/')
        .any(|seg| seg.is_empty() || seg == "." || seg == "..");
    if invalid_segment || !clean.contains('/') {
        return None;
    }

    Some(clean.to_string())
}

#[cfg(test)]
mod tests {
    use super::{
        inspect_git_remote_org_repo, parse_remote_org_repo, run_command_with_timeout,
        run_git_readonly_with_timeout, GitError,
    };
    use std::path::Path;
    use std::process::Command;
    use std::time::{Duration, Instant};
    use tempfile::TempDir;

    fn run_git(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .status()
            .expect("execute git");
        assert!(status.success(), "git {args:?} failed");
    }

    #[test]
    fn parses_scp_like_remote_urls() {
        assert_eq!(
            parse_remote_org_repo("git@github.com:org/repo.git").as_deref(),
            Some("org/repo")
        );
        assert_eq!(
            parse_remote_org_repo("git@github.com:org/repo").as_deref(),
            Some("org/repo")
        );
        assert_eq!(
            parse_remote_org_repo("git@github.com:org/repo.git/").as_deref(),
            Some("org/repo")
        );
        assert_eq!(
            parse_remote_org_repo("git@gitlab.com:group/sub/repo.git").as_deref(),
            Some("group/sub/repo")
        );
        assert_eq!(
            parse_remote_org_repo("github.com:org/my.repo.git").as_deref(),
            Some("org/my.repo")
        );
    }

    #[test]
    fn parses_https_and_http_remote_urls() {
        assert_eq!(
            parse_remote_org_repo("https://github.com/org/repo.git").as_deref(),
            Some("org/repo")
        );
        assert_eq!(
            parse_remote_org_repo("http://github.com/org/repo").as_deref(),
            Some("org/repo")
        );
        assert_eq!(
            parse_remote_org_repo("https://github.com/org/repo/").as_deref(),
            Some("org/repo")
        );
        assert_eq!(
            parse_remote_org_repo("https://github.com/org/repo.git/").as_deref(),
            Some("org/repo")
        );
        assert_eq!(
            parse_remote_org_repo("https://user:token@github.com/org/repo.git").as_deref(),
            Some("org/repo")
        );
        assert_eq!(
            parse_remote_org_repo("https://gitlab.com/org/sub/repo.git").as_deref(),
            Some("org/sub/repo")
        );
        assert_eq!(
            parse_remote_org_repo("  https://github.com/org/repo.git\n").as_deref(),
            Some("org/repo")
        );
    }

    #[test]
    fn parses_ssh_scheme_urls_with_and_without_port() {
        assert_eq!(
            parse_remote_org_repo("ssh://git@github.com/org/repo.git").as_deref(),
            Some("org/repo")
        );
        assert_eq!(
            parse_remote_org_repo("ssh://git@github.com:2222/org/repo.git").as_deref(),
            Some("org/repo")
        );
        assert_eq!(
            parse_remote_org_repo("ssh://github.com/org/repo/").as_deref(),
            Some("org/repo")
        );
        assert_eq!(
            parse_remote_org_repo("ssh://[2001:db8::1]:2222/org/repo.git").as_deref(),
            Some("org/repo")
        );
    }

    #[test]
    fn rejects_empty_malformed_and_file_paths() {
        for invalid in [
            "",
            "   \n\t ",
            "not-a-url",
            "/local/path/to/org/repo.git",
            "./org/repo.git",
            "../org/repo.git",
            "~/org/repo.git",
            "org/repo.git",
            "file:///home/user/org/repo.git",
            "file:org/repo.git",
            "C:/Users/org/repo.git",
            "C:\\Users\\org\\repo.git",
            "https://github.com",
            "https://github.com/",
            "https://github.com/single",
            "https://github.com/single.git",
            "https://github.com/org/.git",
            "https://github.com/.git",
            "https://github.com/org//repo.git",
            "https://github.com/../repo.git",
            "https:///org/repo.git",
            "https://@github.com/org/repo.git",
            "ssh://:2222/org/repo.git",
            "git@github.com:",
            "git@github.com:only-repo.git",
            "@github.com:org/repo.git",
            "git@:org/repo.git",
            "https://github.com/org/my repo.git",
        ] {
            assert_eq!(
                parse_remote_org_repo(invalid),
                None,
                "expected None for {invalid:?}"
            );
        }
    }

    #[test]
    fn inspect_git_remote_org_repo_handles_non_git_missing_and_real_repo() {
        let plain = TempDir::new().expect("create plain dir");
        assert_eq!(inspect_git_remote_org_repo(plain.path()), None);
        assert_eq!(
            inspect_git_remote_org_repo(&plain.path().join("missing")),
            None
        );

        let repo = TempDir::new().expect("create repo dir");
        run_git(repo.path(), &["init"]);
        assert_eq!(inspect_git_remote_org_repo(repo.path()), None);

        run_git(
            repo.path(),
            &["remote", "add", "origin", "git@github.com:grein-org/grein.git"],
        );
        assert_eq!(
            inspect_git_remote_org_repo(repo.path()).as_deref(),
            Some("grein-org/grein")
        );

        run_git(
            repo.path(),
            &[
                "remote",
                "set-url",
                "origin",
                "https://gitlab.com/acme/platform/grein.git/",
            ],
        );
        assert_eq!(
            inspect_git_remote_org_repo(repo.path()).as_deref(),
            Some("acme/platform/grein")
        );
    }

    #[cfg(unix)]
    #[test]
    fn run_command_with_timeout_kills_slow_script_cleanly() {
        use std::os::unix::fs::PermissionsExt;

        let dir = TempDir::new().expect("tempdir");
        let script = dir.path().join("slow.sh");
        std::fs::write(&script, "#!/bin/sh\nsleep 5\necho done\n").expect("write script");
        let mut perms = std::fs::metadata(&script).expect("meta").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).expect("chmod");

        let started = Instant::now();
        let err = run_command_with_timeout(Command::new(&script), Duration::from_millis(80))
            .expect_err("slow script must time out");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "timeout took too long: {:?}",
            started.elapsed()
        );
        assert!(
            matches!(err, GitError::CommandFailed(ref msg) if msg.contains("timed out")),
            "unexpected error: {err:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn run_command_with_timeout_bounds_pipe_drain_when_grandchild_holds_stdout() {
        use std::os::unix::fs::PermissionsExt;

        let dir = TempDir::new().expect("tempdir");
        let script = dir.path().join("orphan.sh");
        std::fs::write(&script, "#!/bin/sh\nsleep 5 &\necho ok\nexit 0\n").expect("write script");
        let mut perms = std::fs::metadata(&script).expect("meta").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).expect("chmod");

        let started = Instant::now();
        let res = run_command_with_timeout(Command::new(&script), Duration::from_secs(2));
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "pipe drain must not block indefinitely: {:?}",
            started.elapsed()
        );
        assert!(
            res.is_ok() || matches!(res, Err(GitError::CommandFailed(_))),
            "unexpected result: {res:?}"
        );

        let missing = dir.path().join("missing");
        assert!(matches!(
            run_git_readonly_with_timeout(&missing, &["status"], Duration::from_millis(50)),
            Err(GitError::CommandFailed(_))
        ));
    }
}
