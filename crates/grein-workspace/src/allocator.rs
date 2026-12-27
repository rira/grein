#![allow(clippy::needless_borrows_for_generic_args)]

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::git::{run_git_readonly, GitRepository, MergeResult};
use crate::process_runner::{self, ProcessError, ProcessOutput, ProcessRunOptions};
use crate::teardown::{TeardownAction, TeardownOutcome};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ThreadId(String);

impl ThreadId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<S: Into<String>> From<S> for ThreadId {
    fn from(value: S) -> Self {
        Self(value.into())
    }
}

impl std::fmt::Display for ThreadId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorktreeMode {
    SharedRead,
    IsolatedWorktree,
}

pub(crate) fn validate_thread_id(thread_id: &str) -> Result<&str, WorkspaceError> {
    let trimmed = thread_id.trim();
    if trimmed.is_empty()
        || trimmed != thread_id
        || trimmed == "."
        || trimmed == ".."
        || trimmed.starts_with('-')
        || trimmed.contains(['/', '\\', '\0', '\n', '\r'])
    {
        return Err(WorkspaceError::InvalidPath);
    }
    let mut components = Path::new(trimmed).components();
    match (components.next(), components.next()) {
        (Some(std::path::Component::Normal(_)), None) => Ok(trimmed),
        _ => Err(WorkspaceError::InvalidPath),
    }
}

const MAX_AUTO_NAMED_ATTEMPTS: usize = 1000;

#[derive(Debug, Clone)]
pub struct WorktreeAllocator {
    repo: GitRepository,
    worktrees_base: Option<PathBuf>,
}

impl WorktreeAllocator {
    pub fn new(repo: GitRepository) -> Self {
        Self {
            repo,
            worktrees_base: None,
        }
    }

    pub fn with_worktrees_base(repo: GitRepository, base: PathBuf) -> Self {
        Self {
            repo,
            worktrees_base: Some(base),
        }
    }

    fn resolve_worktrees_base(&self, primary_root: &Path) -> PathBuf {
        match &self.worktrees_base {
            Some(base) => base.clone(),
            None => grein_core::paths::worktrees_dir_for_repo(primary_root),
        }
    }

    pub fn open_session(&self, thread_id: ThreadId) -> Result<WorktreeSession, WorkspaceError> {
        let tid = validate_thread_id(thread_id.as_str())?;
        let primary_root = crate::worktrees::resolve_primary_repo_root(self.repo.root())
            .unwrap_or_else(|| self.repo.root().to_path_buf());
        let worktree_dir = self.resolve_worktrees_base(&primary_root).join(tid);
        let branch_name = format!("worktree-{tid}");

        Ok(WorktreeSession {
            repo: GitRepository::new(primary_root),
            worktree_dir,
            branch_name,
            mode: WorktreeMode::SharedRead,
        })
    }

    pub fn open_session_auto_named(
        &self,
        thread_id: ThreadId,
    ) -> Result<WorktreeSession, WorkspaceError> {
        let tid = validate_thread_id(thread_id.as_str())?;
        let primary_root = crate::worktrees::resolve_primary_repo_root(self.repo.root())
            .unwrap_or_else(|| self.repo.root().to_path_buf());
        let worktrees_base = self.resolve_worktrees_base(&primary_root);

        let (worktree_dir, branch_name) =
            match crate::worktrees::current_branch_name(self.repo.root()) {
                Some(branch) if branch != "main" && branch != "master" => {
                    let slug = crate::worktrees::sanitize_worktree_dir_slug(&branch);
                    let base_branch = format!("{branch}-wt");
                    let registered_paths: HashSet<PathBuf> =
                        crate::worktrees::list_repo_worktrees(&primary_root)
                            .into_iter()
                            .map(|wt| wt.path)
                            .collect();

                    let mut chosen = None;
                    for n in 1..=MAX_AUTO_NAMED_ATTEMPTS {
                        let dir_name = if n == 1 {
                            slug.clone()
                        } else {
                            format!("{slug}-{n}")
                        };
                        let candidate_branch = if n == 1 {
                            base_branch.clone()
                        } else {
                            format!("{base_branch}-{n}")
                        };
                        let candidate_path = worktrees_base.join(&dir_name);

                        let is_registered = registered_paths.contains(&candidate_path)
                            || fs::canonicalize(&candidate_path)
                                .map(|c| registered_paths.contains(&c))
                                .unwrap_or(false);

                        if !candidate_path.exists()
                            && !is_registered
                            && !branch_ref_exists(&primary_root, &candidate_branch)
                        {
                            chosen = Some((candidate_path, candidate_branch));
                            break;
                        }
                    }
                    chosen.ok_or_else(|| {
                        WorkspaceError::GitError(format!(
                            "exhausted {MAX_AUTO_NAMED_ATTEMPTS} auto-named worktree candidates"
                        ))
                    })?
                }
                _ => (worktrees_base.join(tid), format!("worktree-{tid}")),
            };

        Ok(WorktreeSession {
            repo: GitRepository::new(primary_root),
            worktree_dir,
            branch_name,
            mode: WorktreeMode::SharedRead,
        })
    }
}

fn branch_ref_exists(repo_root: &Path, branch_name: &str) -> bool {
    let ref_name = format!("refs/heads/{branch_name}");
    run_git_readonly(repo_root, &["show-ref", "--verify", "--quiet", &ref_name]).is_some()
}

#[derive(Debug)]
pub struct WorktreeSession {
    repo: GitRepository,
    worktree_dir: PathBuf,
    branch_name: String,
    mode: WorktreeMode,
}

pub type Session = WorktreeSession;

fn git_stderr_or_status(output: &ProcessOutput, label: &str) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if stderr.is_empty() {
        format!("{label} failed with status {}", output.status)
    } else {
        stderr
    }
}

fn suffixed_worktree_dir(base_dir: &Path, attempt: usize) -> PathBuf {
    if attempt <= 1 {
        return base_dir.to_path_buf();
    }
    let name = base_dir
        .file_name()
        .map(|n| format!("{}-{attempt}", n.to_string_lossy()))
        .unwrap_or_else(|| format!("worktree-{attempt}"));
    match base_dir.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(name),
        _ => PathBuf::from(name),
    }
}

impl WorktreeSession {
    pub fn mode(&self) -> WorktreeMode {
        self.mode
    }

    pub fn working_directory(&self) -> &Path {
        match self.mode {
            WorktreeMode::SharedRead => self.repo.root(),
            WorktreeMode::IsolatedWorktree => &self.worktree_dir,
        }
    }

    pub fn branch_name(&self) -> &str {
        &self.branch_name
    }

    pub fn worktree_dir(&self) -> &Path {
        &self.worktree_dir
    }

    fn git_output(dir: &Path, args: &[&str]) -> Result<ProcessOutput, WorkspaceError> {
        let mut cmd = Command::new("git");
        cmd.current_dir(dir)
            .args(args)
            .env("LC_ALL", "C")
            .env("GIT_TERMINAL_PROMPT", "0");
        process_runner::scrub_git_env(&mut cmd);
        let options = ProcessRunOptions {
            timeout: Some(std::time::Duration::from_secs(30)),
            isolate_process_group: true,
            ..ProcessRunOptions::default()
        };
        process_runner::run_command(cmd, &options).map_err(|err| match err {
            ProcessError::Spawn(io_err)
            | ProcessError::Wait(io_err)
            | ProcessError::PipeRead(io_err) => WorkspaceError::Io(io_err),
            other => WorkspaceError::GitError(other.to_string()),
        })
    }

    fn stage_all(&self, dir: &Path) -> Result<(), WorkspaceError> {
        let add_output = Self::git_output(dir, &["add", "-A"])?;

        if !add_output.status.success() {
            return Err(WorkspaceError::GitError(git_stderr_or_status(
                &add_output,
                "git add",
            )));
        }

        Ok(())
    }

    fn remove_worktree_and_branch(&self) -> Result<(), WorkspaceError> {
        let worktree_path_str = self
            .worktree_dir
            .to_str()
            .ok_or(WorkspaceError::InvalidPath)?;

        let wt_out = Self::git_output(
            self.repo.root(),
            &["worktree", "remove", "--force", "--", worktree_path_str],
        )?;
        if !wt_out.status.success() {
            return Err(WorkspaceError::GitError(git_stderr_or_status(
                &wt_out,
                "git worktree remove",
            )));
        }

        let br_out = Self::git_output(
            self.repo.root(),
            &["branch", "-D", "--", self.branch_name.as_str()],
        )?;
        if !br_out.status.success() {
            return Err(WorkspaceError::GitError(git_stderr_or_status(
                &br_out,
                "git branch -D",
            )));
        }

        if fs::symlink_metadata(&self.worktree_dir).is_ok() {
            fs::remove_dir_all(&self.worktree_dir)?;
        }
        Ok(())
    }

    pub fn transition_to_isolated_worktree(&mut self) -> Result<(), WorkspaceError> {
        if self.mode == WorktreeMode::IsolatedWorktree {
            return Ok(());
        }

        if let Some(parent) = self.worktree_dir.parent() {
            fs::create_dir_all(parent)?;
        }

        for attempt in 1..=MAX_AUTO_NAMED_ATTEMPTS {
            let candidate_branch = if attempt == 1 {
                self.branch_name.clone()
            } else {
                format!("{}-{attempt}", self.branch_name)
            };
            let candidate_dir = suffixed_worktree_dir(&self.worktree_dir, attempt);

            if candidate_dir.exists() || branch_ref_exists(self.repo.root(), &candidate_branch) {
                continue;
            }

            let candidate_path_str = candidate_dir.to_str().ok_or(WorkspaceError::InvalidPath)?;

            let output = Self::git_output(
                self.repo.root(),
                &[
                    "worktree",
                    "add",
                    "-b",
                    candidate_branch.as_str(),
                    "--",
                    candidate_path_str,
                    "HEAD",
                ],
            )?;

            if output.status.success() {
                self.branch_name = candidate_branch;
                self.worktree_dir = candidate_dir;
                self.mode = WorktreeMode::IsolatedWorktree;
                return Ok(());
            }

            let stderr = git_stderr_or_status(&output, "git worktree add");
            let lower = stderr.to_ascii_lowercase();
            if lower.contains("already exists")
                || lower.contains("already registered")
                || lower.contains("is already used by worktree")
            {
                continue;
            }
            return Err(WorkspaceError::GitError(stderr));
        }

        Err(WorkspaceError::GitError(format!(
            "exhausted {MAX_AUTO_NAMED_ATTEMPTS} worktree branch candidates"
        )))
    }

    pub fn commit(&self, message: &str) -> Result<(), WorkspaceError> {
        let dir = self.working_directory();

        self.stage_all(dir)?;

        let commit_output = Self::git_output(dir, &["commit", "-m", message])?;

        if !commit_output.status.success() {
            return Err(WorkspaceError::GitError(git_stderr_or_status(
                &commit_output,
                "git commit",
            )));
        }

        Ok(())
    }

    pub fn merge_to_primary(&self) -> Result<MergeResult, WorkspaceError> {
        let output = Self::git_output(
            self.repo.root(),
            &["merge", "--", self.branch_name.as_str()],
        )?;

        if output.status.success() {
            return Ok(MergeResult::Success);
        }

        let merge_head_exists = Self::git_output(
            self.repo.root(),
            &["rev-parse", "--verify", "--quiet", "MERGE_HEAD"],
        )?
        .status
        .success();

        let diff_output = Self::git_output(
            self.repo.root(),
            &["diff", "--name-only", "--diff-filter=U", "--"],
        )?;
        if diff_output.stdout_truncated {
            if merge_head_exists {
                match Self::git_output(self.repo.root(), &["merge", "--abort"]) {
                    Ok(abort_out) if abort_out.status.success() => {}
                    Ok(abort_out) => {
                        return Err(WorkspaceError::GitError(format!(
                            "git diff --name-only --diff-filter=U output truncated; {}",
                            git_stderr_or_status(&abort_out, "git merge --abort")
                        )));
                    }
                    Err(err) => {
                        return Err(WorkspaceError::GitError(format!(
                            "git diff --name-only --diff-filter=U output truncated; git merge --abort failed: {err}"
                        )));
                    }
                }
            }
            return Err(WorkspaceError::GitError(
                "git diff --name-only --diff-filter=U output truncated".to_string(),
            ));
        }
        let files_str = String::from_utf8_lossy(&diff_output.stdout);
        let conflicting_files: Vec<String> = files_str
            .lines()
            .map(|line| line.trim().to_string())
            .filter(|line| !line.is_empty())
            .collect();

        if merge_head_exists || !conflicting_files.is_empty() {
            let abort_out = Self::git_output(self.repo.root(), &["merge", "--abort"])?;
            if !abort_out.status.success() {
                return Err(WorkspaceError::GitError(git_stderr_or_status(
                    &abort_out,
                    "git merge --abort",
                )));
            }
            return Ok(MergeResult::Conflict { conflicting_files });
        }

        Err(WorkspaceError::GitError(git_stderr_or_status(
            &output,
            "git merge",
        )))
    }

    pub fn close(&mut self, action: TeardownAction) -> Result<TeardownOutcome, WorkspaceError> {
        match action {
            TeardownAction::AutoPruneClean => {
                if self.mode == WorktreeMode::IsolatedWorktree {
                    let status_output =
                        Self::git_output(&self.worktree_dir, &["status", "--porcelain"])?;

                    if !status_output.status.success() {
                        return Err(WorkspaceError::GitError(git_stderr_or_status(
                            &status_output,
                            "git status",
                        )));
                    }

                    let stdout = String::from_utf8_lossy(&status_output.stdout);
                    if !stdout.trim().is_empty() {
                        return Ok(TeardownOutcome::Kept);
                    }

                    let rev_range = format!("HEAD..refs/heads/{}", self.branch_name);
                    let rev_output = Self::git_output(
                        self.repo.root(),
                        &["rev-list", "--count", &rev_range, "--"],
                    )?;
                    if !rev_output.status.success() {
                        return Err(WorkspaceError::GitError(git_stderr_or_status(
                            &rev_output,
                            "git rev-list",
                        )));
                    }
                    let ahead_count: usize = String::from_utf8_lossy(&rev_output.stdout)
                        .trim()
                        .parse()
                        .map_err(|err| {
                            WorkspaceError::GitError(format!("invalid rev-list count: {err}"))
                        })?;
                    if ahead_count > 0 {
                        return Ok(TeardownOutcome::Kept);
                    }

                    self.remove_worktree_and_branch()?;
                    self.mode = WorktreeMode::SharedRead;
                    Ok(TeardownOutcome::Pruned)
                } else {
                    Ok(TeardownOutcome::Pruned)
                }
            }
            TeardownAction::Keep => Ok(TeardownOutcome::Kept),
            TeardownAction::Discard => {
                if self.mode == WorktreeMode::IsolatedWorktree {
                    self.remove_worktree_and_branch()?;
                    self.mode = WorktreeMode::SharedRead;
                }
                Ok(TeardownOutcome::Discarded)
            }
            TeardownAction::Merge => match self.merge_to_primary()? {
                MergeResult::Success => {
                    if self.mode == WorktreeMode::IsolatedWorktree {
                        self.remove_worktree_and_branch()?;
                        self.mode = WorktreeMode::SharedRead;
                    }
                    Ok(TeardownOutcome::Merged)
                }
                MergeResult::Conflict { conflicting_files } => {
                    Err(WorkspaceError::MergeConflict(conflicting_files))
                }
            },
        }
    }
}

#[derive(Debug)]
pub enum WorkspaceError {
    Io(std::io::Error),
    GitError(String),
    InvalidPath,
    MergeConflict(Vec<String>),
}

impl std::fmt::Display for WorkspaceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(err) => write!(f, "I/O error: {err}"),
            Self::GitError(msg) => write!(f, "Git error: {msg}"),
            Self::InvalidPath => write!(f, "Invalid worktree path"),
            Self::MergeConflict(files) => {
                write!(f, "Merge conflict in files: {}", files.join(", "))
            }
        }
    }
}

impl std::error::Error for WorkspaceError {}

impl From<std::io::Error> for WorkspaceError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}
