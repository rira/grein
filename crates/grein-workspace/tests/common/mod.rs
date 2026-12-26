#![allow(dead_code)]

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use grein_workspace::pty_session::{InteractivePtySession, PtyScreenSnapshot};
use tempfile::TempDir;

static ENV_MUTEX: Mutex<()> = Mutex::new(());

pub struct EnvVarGuard {
    key: &'static str,
    prev: Option<OsString>,
    _lock: MutexGuard<'static, ()>,
}

impl EnvVarGuard {
    pub fn set(key: &'static str, val: &Path) -> Self {
        let lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var_os(key);
        std::env::set_var(key, val);
        Self {
            key,
            prev,
            _lock: lock,
        }
    }
}

impl Drop for EnvVarGuard {
    fn drop(&mut self) {
        match self.prev.take() {
            Some(v) => std::env::set_var(self.key, v),
            None => std::env::remove_var(self.key),
        }
    }
}

pub fn run_git_env(dir: &Path, args: &[&str], extra_env: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new("git");
    cmd.args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0");
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    cmd.output().expect("execute git")
}

pub fn run_git_ok(dir: &Path, args: &[&str]) -> String {
    let out = run_git_env(dir, args, &[]);
    assert!(
        out.status.success(),
        "git {args:?} failed in {}: {}",
        dir.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

pub fn run_git(dir: &Path, args: &[&str]) -> String {
    run_git_ok(dir, args).trim().to_string()
}

pub fn branch_exists(dir: &Path, branch: &str) -> bool {
    let ref_name = format!("refs/heads/{branch}");
    Command::new("git")
        .args(["show-ref", "--verify", "--quiet", &ref_name])
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .status()
        .expect("failed to execute git show-ref")
        .success()
}

pub fn commit_without_repo_user_config(dir: &Path, msg: &str) {
    let out = run_git_env(
        dir,
        &["commit", "-m", msg],
        &[
            ("GIT_AUTHOR_NAME", "Setup"),
            ("GIT_AUTHOR_EMAIL", "setup@local"),
            ("GIT_COMMITTER_NAME", "Setup"),
            ("GIT_COMMITTER_EMAIL", "setup@local"),
        ],
    );
    assert!(
        out.status.success(),
        "git commit failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

pub fn init_git_repo_with_file(file_name: &str, contents: &str) -> TempDir {
    let temp = TempDir::new().expect("tempdir");
    let root = temp.path();
    run_git(root, &["init"]);
    run_git(root, &["config", "user.name", "Test"]);
    run_git(root, &["config", "user.email", "test@example.com"]);
    fs::write(root.join(file_name), contents).expect("write initial file");
    run_git(root, &["add", "."]);
    run_git(root, &["commit", "-m", "initial"]);
    temp
}

pub fn init_git_repo() -> TempDir {
    init_git_repo_with_file("README.md", "# Grein\n")
}

pub fn init_repo_with_branch(branch: &str) -> TempDir {
    let temp_dir = TempDir::new().expect("create temp dir");
    let root = temp_dir.path();
    run_git(root, &["init", "-b", branch]);
    run_git(root, &["config", "user.name", "Grein Test"]);
    run_git(root, &["config", "user.email", "test@grein.dev"]);
    fs::write(root.join("README.md"), "base\n").expect("write README");
    run_git(root, &["add", "."]);
    run_git(root, &["commit", "-m", "Initial commit"]);
    temp_dir
}

pub fn init_repo_without_user_config(parent: &Path, name: &str) -> PathBuf {
    let repo = parent.join(name);
    fs::create_dir_all(&repo).expect("create repo dir");
    run_git_ok(&repo, &["init"]);
    fs::write(repo.join("tracked.txt"), "base line\n").expect("write tracked");
    run_git_ok(&repo, &["add", "tracked.txt"]);
    commit_without_repo_user_config(&repo, "initial");
    fs::canonicalize(&repo).expect("canonicalize repo")
}

pub fn init_repo_with_user_config(parent: &Path, name: &str) -> PathBuf {
    let repo = parent.join(name);
    fs::create_dir_all(&repo).expect("create repo dir");
    run_git_ok(&repo, &["init"]);
    run_git_ok(&repo, &["config", "user.name", "Test User"]);
    run_git_ok(&repo, &["config", "user.email", "test@example.com"]);
    fs::write(repo.join("README.md"), "initial\n").expect("write readme");
    run_git_ok(&repo, &["add", "."]);
    run_git_ok(&repo, &["commit", "-m", "initial"]);
    fs::canonicalize(&repo).expect("canonicalize repo")
}

pub struct UpdateSignal {
    pub counter: Mutex<u64>,
    cv: Condvar,
}

impl UpdateSignal {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            counter: Mutex::new(0),
            cv: Condvar::new(),
        })
    }

    pub fn callback(self: &Arc<Self>) -> Arc<dyn Fn() + Send + Sync> {
        let signal = Arc::clone(self);
        Arc::new(move || {
            let mut guard = signal.counter.lock().expect("signal mutex poisoned");
            *guard = guard.saturating_add(1);
            signal.cv.notify_all();
        })
    }

    pub fn wait_for(
        &self,
        session: &InteractivePtySession,
        timeout: Duration,
        predicate: impl Fn(&PtyScreenSnapshot) -> bool,
    ) -> PtyScreenSnapshot {
        let deadline = Instant::now() + timeout;
        let mut guard = self.counter.lock().expect("signal mutex poisoned");
        loop {
            let snapshot = session.snapshot();
            if predicate(&snapshot) {
                return snapshot;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                panic!(
                    "timed out waiting for PTY condition; plain_text:\n---\n{}\n---",
                    snapshot.plain_text()
                );
            }
            let (next_guard, _) = self
                .cv
                .wait_timeout(guard, remaining.min(Duration::from_millis(25)))
                .expect("signal condvar poisoned");
            guard = next_guard;
        }
    }
}
