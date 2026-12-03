use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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

pub(crate) fn run_git_readonly(path: &Path, args: &[&str]) -> Option<String> {
    if !path.is_dir() {
        return None;
    }

    let output = Command::new("git")
        .arg("-C")
        .arg(path)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .output()
        .ok()?;

    if !output.status.success() {
        return None;
    }

    Some(String::from_utf8_lossy(&output.stdout).into_owned())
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
    use super::{inspect_git_remote_org_repo, parse_remote_org_repo};
    use std::path::Path;
    use std::process::Command;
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
}
