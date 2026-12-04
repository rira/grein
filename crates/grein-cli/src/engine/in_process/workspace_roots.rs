use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use grein_core::model::{
    Anchor, AnchorId, AuthorRole, ConversationNode, NodeId, Thread, ThreadId, ThreadKind,
    ThreadStatus,
};
use grein_core::port::ServerInfo;
use serde_json::Value;

use super::super::types::{slugify_anchor, storage_err};
use super::super::EngineError;
use super::{EngineRuntime, InProcessEngine};

pub(super) fn format_utc_timestamp_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let secs_of_day = secs.rem_euclid(86_400);
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;

    // Howard Hinnant's civil-from-days algorithm in UTC.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(month <= 2);

    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

pub(super) fn read_shadow_primary_root_from_ancestors(path: &Path) -> Option<PathBuf> {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    for ancestor in canonical.ancestors() {
        let meta_path = ancestor.join(grein_workspace::shadow::SHADOW_META_FILE);
        let Ok(bytes) = std::fs::read(meta_path) else {
            continue;
        };
        let Ok(meta) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        let Some(raw) = meta.get("primary_root").and_then(Value::as_str) else {
            continue;
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let primary = PathBuf::from(trimmed);
        return Some(std::fs::canonicalize(&primary).unwrap_or(primary));
    }
    None
}

fn non_empty_trimmed(opt: Option<&str>) -> Option<&str> {
    opt.map(str::trim).filter(|s| !s.is_empty())
}

fn canonicalize_lossy(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

impl EngineRuntime {
    pub(super) fn resolve_canonical_workspace_root(&self, path: &Path) -> PathBuf {
        if let Some(root) = read_shadow_primary_root_from_ancestors(path) {
            return root;
        }
        if let Some(root) = self.git_inspector.resolve_primary_repo_root(path) {
            return canonicalize_lossy(&root);
        }
        canonicalize_lossy(path)
    }

    pub(super) fn resolve_canonical_workspace_root_str(&self, path: &Path) -> String {
        self.resolve_canonical_workspace_root(path)
            .to_string_lossy()
            .into_owned()
    }

    pub(super) fn persist_root_workspace_root(
        &self,
        tid: ThreadId,
        dir: &Path,
    ) -> Result<(), EngineError> {
        let ws_root = self.resolve_canonical_workspace_root_str(dir);
        self.storage
            .set_thread_workspace_root(tid, Some(&ws_root))
            .map_err(storage_err)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn insert_new_thread_with_anchor(
        &self,
        parent_node_id: NodeId,
        default_title: String,
        custom_name: Option<String>,
        parent_thread_id: Option<ThreadId>,
        kind: ThreadKind,
        cwd: Option<String>,
        agent_provider: Option<String>,
        workspace_root: Option<String>,
    ) -> Result<Thread, EngineError> {
        let anchor_title = custom_name.as_deref().unwrap_or(&default_title);
        let anchor_id = AnchorId::new();
        let anchor = Anchor {
            level: 1,
            title: anchor_title.to_string(),
            slug: slugify_anchor(anchor_title),
            line_number: 1,
        };
        self.storage
            .insert_anchor(&anchor_id.0, &anchor)
            .map_err(storage_err)?;

        let mut thread = Thread::new(
            ThreadId::new_v7(),
            parent_node_id,
            anchor_id,
            parent_node_id,
            ThreadStatus::Idle,
        )
        .with_kind(kind)
        .with_title(default_title)
        .with_custom_name(custom_name);
        thread.parent_thread_id = parent_thread_id;
        thread.agent_provider = agent_provider;
        if let Some(dir) = cwd {
            thread = thread.with_cwd(dir);
        }
        if let Some(ws_root) = workspace_root {
            thread = thread.with_workspace_root(ws_root);
        }
        self.storage.insert_thread(&thread).map_err(storage_err)?;
        self.storage
            .get_thread(&thread.id)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::Storage("created thread missing".to_string()))
    }

    pub(super) fn resolve_thread_workspace_root(&self, thread: &Thread) -> PathBuf {
        if let Some(ws) = non_empty_trimmed(thread.workspace_root.as_deref()) {
            return canonicalize_lossy(Path::new(ws));
        }

        let mut ancestors = Vec::new();
        let mut seen = HashSet::new();
        seen.insert(thread.id);
        let mut cur_parent = thread.parent_thread_id;
        while let Some(pid) = cur_parent {
            if !seen.insert(pid) {
                break;
            }
            let Ok(Some(parent)) = self.storage.get_thread(&pid) else {
                break;
            };
            if let Some(ws) = non_empty_trimmed(parent.workspace_root.as_deref()) {
                return canonicalize_lossy(Path::new(ws));
            }
            cur_parent = parent.parent_thread_id;
            ancestors.push(parent);
        }

        if let Some(cwd) = non_empty_trimmed(thread.cwd.as_deref()) {
            return canonicalize_lossy(Path::new(cwd));
        }
        for ancestor in ancestors {
            if let Some(cwd) = non_empty_trimmed(ancestor.cwd.as_deref()) {
                return canonicalize_lossy(Path::new(cwd));
            }
        }

        canonicalize_lossy(&self.cwd)
    }

    pub(super) fn resolve_thread_workspace_root_str(&self, thread: &Thread) -> String {
        self.resolve_canonical_workspace_root_str(&self.resolve_thread_workspace_root(thread))
    }

    pub(super) fn resolve_agent_thread_workspace_root(
        &self,
        resolved_cwd: Option<&str>,
        cwd_was_explicit: bool,
        parent_thread: Option<&Thread>,
    ) -> Option<String> {
        if cwd_was_explicit {
            if let Some(dir) = resolved_cwd {
                return Some(self.resolve_canonical_workspace_root_str(Path::new(dir)));
            }
        }
        if let Some(parent) = parent_thread {
            return Some(self.resolve_thread_workspace_root_str(parent));
        }
        Some(self.resolve_canonical_workspace_root_str(&self.cwd))
    }

    pub(super) fn resolve_terminal_workspace_root(
        &self,
        explicit_cwd: Option<&str>,
        resolved_cwd: &str,
        parent_thread: Option<&Thread>,
    ) -> Option<String> {
        if non_empty_trimmed(explicit_cwd).is_none() {
            if let Some(parent) = parent_thread {
                return Some(self.resolve_thread_workspace_root_str(parent));
            }
        }
        Some(self.resolve_canonical_workspace_root_str(Path::new(resolved_cwd)))
    }

    pub(super) fn resolve_group_workspace_root(
        &self,
        parent_thread_id: Option<ThreadId>,
        explicit_cwd: Option<&str>,
    ) -> Option<String> {
        if let Some(dir) = non_empty_trimmed(explicit_cwd) {
            return Some(self.resolve_canonical_workspace_root_str(Path::new(dir)));
        }
        if let Some(pid) = parent_thread_id {
            if let Ok(Some(parent)) = self.storage.get_thread(&pid) {
                return Some(self.resolve_thread_workspace_root_str(&parent));
            }
        }
        Some(self.resolve_canonical_workspace_root_str(&self.cwd))
    }

    pub(super) fn resolve_fork_workspace_root(
        &self,
        source_thread: Option<&Thread>,
        parent_cwd: Option<&str>,
    ) -> Option<String> {
        if let Some(thread) = source_thread {
            return Some(self.resolve_thread_workspace_root_str(thread));
        }
        if let Some(cwd) = non_empty_trimmed(parent_cwd) {
            return Some(self.resolve_canonical_workspace_root_str(Path::new(cwd)));
        }
        Some(self.resolve_canonical_workspace_root_str(&self.cwd))
    }

    pub(super) fn collect_unique_workspace_roots(&self, threads: &[Thread]) -> Vec<PathBuf> {
        let mut roots = Vec::new();
        let mut seen = HashSet::new();
        let mut push_root = |raw: &Path| {
            let resolved = self.resolve_canonical_workspace_root(raw);
            if seen.insert(resolved.clone()) {
                roots.push(resolved);
            }
        };

        push_root(&self.cwd);
        for thread in threads {
            if let Some(ws) = non_empty_trimmed(thread.workspace_root.as_deref()) {
                push_root(Path::new(ws));
            }
            if let Some(cwd) = non_empty_trimmed(thread.cwd.as_deref()) {
                push_root(Path::new(cwd));
            }
        }
        if let Ok(sessions) = self.active_pty_sessions.lock() {
            for session in sessions.values() {
                if let Some(cwd) = non_empty_trimmed(session.snapshot().cwd.as_deref()) {
                    push_root(Path::new(cwd));
                }
                if let Some(os_cwd) = session.live_cwd() {
                    push_root(&os_cwd);
                }
            }
        }
        roots
    }

    fn thread_matches_workspace_target(
        &self,
        thread: &Thread,
        canonical_cwd: &Path,
        target_root: &Path,
    ) -> bool {
        let mut candidates = Vec::new();
        if let Some(ws) = non_empty_trimmed(thread.workspace_root.as_deref()) {
            candidates.push(PathBuf::from(ws));
        }
        if let Some(cwd) = non_empty_trimmed(thread.cwd.as_deref()) {
            candidates.push(PathBuf::from(cwd));
        }
        if candidates.is_empty() {
            candidates.push(self.cwd.clone());
        }

        candidates.into_iter().any(|cand| {
            let canon = canonicalize_lossy(&cand);
            let resolved = self.resolve_canonical_workspace_root(&canon);
            canon == canonical_cwd
                || canon == target_root
                || resolved == target_root
                || resolved == canonical_cwd
        })
    }
}

pub(super) fn is_non_git_prune_error(msg: &str) -> bool {
    msg.contains("Not a git repository")
        || msg.contains("not inside a git repository")
        || msg.contains("Not a workspace directory")
}

pub(super) fn is_noop_prune_message(msg: &str) -> bool {
    msg.is_empty()
        || msg == "Worktrees clean (nothing to prune)"
        || msg == "Shadow workspaces clean (nothing to prune)"
}

impl InProcessEngine {
    fn try_migrate_legacy_for_anchor(&self, anchor: &Path) {
        if self
            .runtime
            .allow_legacy_migration
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            let _ = self.runtime.storage.migrate_legacy_workspace_for_cwd(anchor);
        }
    }

    pub(super) async fn focus_or_create_workspace_root_impl(
        &self,
        cwd: &Path,
    ) -> Result<ThreadId, EngineError> {
        self.focus_or_create_workspace_inner(cwd, None).await
    }

    pub(super) async fn focus_or_create_workspace_for_mode_impl(
        &self,
        cwd: &Path,
        kind: ThreadKind,
    ) -> Result<ThreadId, EngineError> {
        self.focus_or_create_workspace_inner(cwd, Some(kind)).await
    }

    async fn focus_or_create_workspace_inner(
        &self,
        cwd: &Path,
        preferred_kind: Option<ThreadKind>,
    ) -> Result<ThreadId, EngineError> {
        if matches!(preferred_kind, Some(ThreadKind::Group)) {
            return Err(EngineError::InvalidParams(
                "cannot focus workspace root as a group thread".to_string(),
            ));
        }
        if !cwd.is_dir() {
            return Err(EngineError::InvalidParams(format!(
                "workspace cwd does not exist or is not a directory: {}",
                cwd.display()
            )));
        }
        let canonical_cwd = std::fs::canonicalize(cwd).map_err(|e| {
            EngineError::InvalidParams(format!(
                "failed to resolve workspace cwd {}: {e}",
                cwd.display()
            ))
        })?;
        let canonical_cwd_str = canonical_cwd
            .to_str()
            .map(ToOwned::to_owned)
            .ok_or_else(|| {
                EngineError::InvalidParams("workspace cwd is not valid UTF-8".to_string())
            })?;

        let target_root = self.runtime.resolve_canonical_workspace_root(&canonical_cwd);
        let target_root_str = target_root
            .to_str()
            .map(ToOwned::to_owned)
            .ok_or_else(|| {
                EngineError::InvalidParams("workspace root is not valid UTF-8".to_string())
            })?;

        self.try_migrate_legacy_for_anchor(&target_root);

        let threads = self.runtime.storage.list_threads().map_err(storage_err)?;
        let find_matching_root = |kind: ThreadKind| {
            threads.iter().find(|t| {
                t.parent_thread_id.is_none()
                    && t.kind == kind
                    && self
                        .runtime
                        .thread_matches_workspace_target(t, &canonical_cwd, &target_root)
            })
        };
        let existing = match preferred_kind {
            None => find_matching_root(ThreadKind::Agent)
                .or_else(|| find_matching_root(ThreadKind::Terminal)),
            Some(ThreadKind::Agent) => find_matching_root(ThreadKind::Agent),
            Some(ThreadKind::Terminal) => find_matching_root(ThreadKind::Terminal)
                .or_else(|| find_matching_root(ThreadKind::Agent)),
            Some(ThreadKind::Group) => None,
        };
        if let Some(found) = existing {
            return Ok(found.id);
        }

        if preferred_kind == Some(ThreadKind::Terminal) {
            let created = self
                .create_terminal_impl(None, None, Some(&canonical_cwd_str), 24, 80)
                .await?;
            return super::super::types::parse_typed_id(&created.thread_id).ok_or_else(|| {
                EngineError::Storage("created terminal thread id invalid".to_string())
            });
        }

        let title = target_root
            .file_name()
            .or_else(|| canonical_cwd.file_name())
            .and_then(|n| n.to_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Root")
            .to_string();
        let resolved_provider = self.runtime.effective_available_default_provider_id();

        let root_node = ConversationNode::new_root(AuthorRole::System, "");
        self.runtime
            .storage
            .insert_node(&root_node)
            .map_err(storage_err)?;

        let created = self.runtime.insert_new_thread_with_anchor(
            root_node.id,
            title,
            None,
            None,
            ThreadKind::Agent,
            Some(canonical_cwd_str),
            resolved_provider,
            Some(target_root_str),
        )?;
        {
            let mut state = self.runtime.lock()?;
            state.last_node = Some(root_node.id);
        }

        let _ = self
            .runtime
            .emit_thread_created_with_turns(&created, false, Vec::new())?;
        Ok(created.id)
    }

    pub(super) async fn server_info_impl(&self) -> Result<Option<ServerInfo>, EngineError> {
        Ok(Some(ServerInfo {
            version: env!("CARGO_PKG_VERSION").to_string(),
            protocol_version: 1,
            pid: std::process::id(),
            started_at: self.runtime.started_at.clone(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::Arc;

    use grein_core::model::ThreadId;
    use grein_core::storage::sqlite::SqliteStorage;
    use grein_workspace::RoutingWorkspaceIsolator;

    use super::super::super::ports::ThreadUseCasePort;
    use super::super::super::types::parse_typed_id;
    use super::super::{EngineDependencies, InProcessEngine};

    fn init_git_repo(dir: &Path) -> PathBuf {
        std::fs::create_dir_all(dir).expect("mkdir repo");
        let run = |args: &[&str]| {
            let status = Command::new("git")
                .args(args)
                .current_dir(dir)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_SYSTEM", "/dev/null")
                .status()
                .expect("run git");
            assert!(status.success(), "git {args:?} failed");
        };
        run(&["init"]);
        run(&["config", "user.name", "Grein Test"]);
        run(&["config", "user.email", "test@grein.dev"]);
        std::fs::write(dir.join("README.md"), "# Repo\n").expect("write README");
        run(&["add", "."]);
        run(&["commit", "-m", "initial"]);
        std::fs::canonicalize(dir).expect("canon repo")
    }

    fn hybrid_engine(db_path: &Path, launch_cwd: PathBuf) -> InProcessEngine {
        let storage = Arc::new(SqliteStorage::open(db_path).expect("open sqlite"));
        let mut deps = EngineDependencies::for_storage(storage, launch_cwd, None);
        deps.workspace = Arc::new(RoutingWorkspaceIsolator::new());
        InProcessEngine::with_dependencies(deps).expect("with_dependencies")
    }

    #[tokio::test]
    async fn multi_repo_ensure_thread_worktree_and_prune_worktrees_use_thread_roots() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _xdg = crate::test_env::isolate_xdg(temp.path()).await;

        let repo_a = init_git_repo(&temp.path().join("repo-a"));
        let repo_b = init_git_repo(&temp.path().join("repo-b"));
        let plain_launch = temp.path().join("plain-launch");
        std::fs::create_dir_all(&plain_launch).expect("mkdir plain_launch");
        let db_path = temp.path().join("global.db");

        // Launch global engine in non-git `plain_launch` while managing Repo A & Repo B!
        let engine = hybrid_engine(&db_path, plain_launch.clone());
        let root_a_tid = engine
            .focus_or_create_workspace_root(&repo_a)
            .await
            .expect("root a");
        let root_b_tid = engine
            .focus_or_create_workspace_root(&repo_b)
            .await
            .expect("root b");
        let branch_a = engine
            .fork_thread_with_title(Some(&root_a_tid.0.to_string()), Some("Branch A"))
            .await
            .expect("fork a");
        let branch_b = engine
            .fork_thread_with_title(Some(&root_b_tid.0.to_string()), Some("Branch B"))
            .await
            .expect("fork b");

        let wt_a = engine
            .ensure_thread_worktree(&branch_a.thread_id)
            .await
            .expect("wt a");
        let wt_b = engine
            .ensure_thread_worktree(&branch_b.thread_id)
            .await
            .expect("wt b");

        let wt_base_a = std::fs::canonicalize(grein_core::paths::worktrees_dir_for_repo(&repo_a))
            .unwrap_or_else(|_| grein_core::paths::worktrees_dir_for_repo(&repo_a));
        let wt_base_b = std::fs::canonicalize(grein_core::paths::worktrees_dir_for_repo(&repo_b))
            .unwrap_or_else(|_| grein_core::paths::worktrees_dir_for_repo(&repo_b));
        assert!(
            Path::new(&wt_a).starts_with(&wt_base_a),
            "wt_a {wt_a} must be under repo A worktrees {}",
            wt_base_a.display()
        );
        assert!(
            Path::new(&wt_b).starts_with(&wt_base_b),
            "wt_b {wt_b} must be under repo B worktrees {}",
            wt_base_b.display()
        );

        // Verify stale worktrees in BOTH Repo A and Repo B are pruned even when engine launched in plain_launch.
        let stale_a = temp.path().join("stale-a");
        let stale_b = temp.path().join("stale-b");
        for (repo, stale, branch) in [
            (&repo_a, &stale_a, "stale-br-a"),
            (&repo_b, &stale_b, "stale-br-b"),
        ] {
            assert!(Command::new("git")
                .args(["worktree", "add", "-b", branch])
                .arg(stale)
                .current_dir(repo)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_SYSTEM", "/dev/null")
                .status()
                .expect("git worktree add")
                .success());
            std::fs::remove_dir_all(stale).expect("delete stale wt");
        }

        let prune_summary = engine.prune_worktrees().await.expect("prune multi-repo");
        assert!(
            prune_summary.contains("stale-a") && prune_summary.contains("stale-b"),
            "prune summary must include both repos: {prune_summary}"
        );
    }

    #[tokio::test]
    async fn focus_or_create_workspace_root_matches_worktree_subdir_and_preserves_roots_across_launches(
    ) {
        let temp = tempfile::tempdir().expect("tempdir");
        let _xdg = crate::test_env::isolate_xdg(temp.path()).await;

        let repo_a = init_git_repo(&temp.path().join("alpha-repo"));
        let repo_a_sub = repo_a.join("crates/sub");
        std::fs::create_dir_all(&repo_a_sub).expect("mkdir sub");
        let repo_b = init_git_repo(&temp.path().join("beta-repo"));
        let plain_c = temp.path().join("plain-gamma");
        std::fs::create_dir_all(&plain_c).expect("mkdir plain_c");
        let canon_plain_c = std::fs::canonicalize(&plain_c).expect("canon plain_c");
        let db_path = temp.path().join("global_focus.db");

        // Launch 1 in Repo A -> ensure_main_thread pins workspace_root = repo_a.
        let engine1 = hybrid_engine(&db_path, repo_a.clone());
        let main = engine1.ensure_main_thread().await.expect("ensure main");
        let main_tid: ThreadId = parse_typed_id(&main.thread_id).unwrap();

        let info = engine1
            .server_info()
            .await
            .expect("server_info")
            .expect("Some(ServerInfo)");
        assert_eq!(info.protocol_version, 1);
        assert_eq!(info.pid, std::process::id());
        assert!(!info.started_at.is_empty());

        // Branch from Main and allocate a worktree for it.
        let branch_a = engine1
            .fork_thread_with_title(Some(&main.thread_id), Some("feat"))
            .await
            .expect("fork");
        let wt_a = PathBuf::from(
            engine1
                .ensure_thread_worktree(&branch_a.thread_id)
                .await
                .expect("wt_a"),
        );

        // Focusing Repo A, a subdirectory of Repo A, or a linked worktree of Repo A returns Main!
        assert_eq!(
            engine1
                .focus_or_create_workspace_root(&repo_a)
                .await
                .unwrap(),
            main_tid
        );
        assert_eq!(
            engine1
                .focus_or_create_workspace_root(&repo_a_sub)
                .await
                .unwrap(),
            main_tid
        );
        assert_eq!(
            engine1
                .focus_or_create_workspace_root(&wt_a)
                .await
                .unwrap(),
            main_tid
        );

        // Focusing Repo B creates a second Agent root titled "beta-repo" with persisted cwd & workspace_root.
        let root_b_tid = engine1
            .focus_or_create_workspace_root(&repo_b)
            .await
            .expect("create root b");
        assert_ne!(root_b_tid, main_tid);
        let root_b_row = engine1
            .runtime
            .storage
            .get_thread(&root_b_tid)
            .unwrap()
            .unwrap();
        assert_eq!(root_b_row.title, "beta-repo");
        assert_eq!(root_b_row.cwd.as_deref(), Some(repo_b.to_str().unwrap()));
        assert_eq!(
            root_b_row.workspace_root.as_deref(),
            Some(repo_b.to_str().unwrap())
        );

        // set_thread_cwd updates cwd without erasing workspace_root.
        let repo_b_sub = repo_b.join("nested");
        std::fs::create_dir_all(&repo_b_sub).expect("mkdir repo_b_sub");
        engine1
            .set_thread_cwd(&root_b_tid.0.to_string(), repo_b_sub.to_str().unwrap())
            .await
            .expect("set_thread_cwd");
        let after_cwd = engine1
            .runtime
            .storage
            .get_thread(&root_b_tid)
            .unwrap()
            .unwrap();
        assert_eq!(
            after_cwd.cwd.as_deref(),
            Some(std::fs::canonicalize(&repo_b_sub).unwrap().to_str().unwrap())
        );
        assert_eq!(
            after_cwd.workspace_root.as_deref(),
            Some(repo_b.to_str().unwrap())
        );

        // ThreadMeta includes populated workspace_root.
        let meta = engine1.thread_metadata().await.expect("meta");
        let meta_main = meta
            .iter()
            .find(|m| m.thread_id == main.thread_id)
            .expect("meta main");
        assert_eq!(
            meta_main.workspace_root.as_deref(),
            Some(repo_a.to_str().unwrap())
        );
        let meta_b = meta
            .iter()
            .find(|m| m.thread_id == root_b_tid.0.to_string())
            .expect("meta b");
        assert_eq!(
            meta_b.workspace_root.as_deref(),
            Some(repo_b.to_str().unwrap())
        );

        drop(engine1);

        // Launch 2 from plain_c: Main's workspace_root must remain repo_a, and routing isolator
        // creates git worktree in Repo A and shadow copy in non-git plain_c simultaneously!
        let engine2 = hybrid_engine(&db_path, canon_plain_c.clone());
        assert_eq!(
            engine2
                .focus_or_create_workspace_root(&repo_a)
                .await
                .unwrap(),
            main_tid
        );
        assert_eq!(
            engine2
                .focus_or_create_workspace_root(&repo_b)
                .await
                .unwrap(),
            root_b_tid
        );

        let root_c_tid = engine2
            .focus_or_create_workspace_root(&canon_plain_c)
            .await
            .expect("create plain_c root");
        assert_ne!(root_c_tid, main_tid);
        assert_ne!(root_c_tid, root_b_tid);

        let wt_main = engine2
            .ensure_thread_worktree(&main.thread_id)
            .await
            .expect("main worktree in repo_a");
        assert!(Path::new(&wt_main).join(".git").exists());

        let shadow_c = engine2
            .ensure_thread_worktree(&root_c_tid.0.to_string())
            .await
            .expect("shadow copy in plain_c");
        assert!(Path::new(&shadow_c).is_dir());
        assert!(!Path::new(&shadow_c).join(".git").exists());

        // Default ThreadUseCasePort::server_info returns Ok(None).
        struct MinimalDefaultPort;
        #[async_trait::async_trait]
        impl ThreadUseCasePort for MinimalDefaultPort {
            async fn ensure_main_thread(
                &self,
            ) -> Result<super::super::super::types::ThreadSummary, super::super::super::EngineError>
            {
                unreachable!()
            }
            async fn fork_thread(
                &self,
                _: Option<&str>,
            ) -> Result<super::super::super::types::ThreadSummary, super::super::super::EngineError>
            {
                unreachable!()
            }
            async fn fork_thread_with_title(
                &self,
                _: Option<&str>,
                _: Option<&str>,
            ) -> Result<super::super::super::types::ThreadSummary, super::super::super::EngineError>
            {
                unreachable!()
            }
            async fn create_root_thread(
                &self,
                _: Option<&str>,
            ) -> Result<super::super::super::types::ThreadSummary, super::super::super::EngineError>
            {
                unreachable!()
            }
            async fn rename_thread(
                &self,
                _: &str,
                _: &str,
            ) -> Result<super::super::super::types::ThreadSummary, super::super::super::EngineError>
            {
                unreachable!()
            }
            async fn list_threads(
                &self,
            ) -> Result<
                Vec<super::super::super::types::ThreadSummary>,
                super::super::super::EngineError,
            > {
                unreachable!()
            }
            async fn get_transcript(
                &self,
            ) -> Result<
                Vec<super::super::super::types::TranscriptEntry>,
                super::super::super::EngineError,
            > {
                unreachable!()
            }
            async fn get_thread_transcript(
                &self,
                _: &str,
            ) -> Result<
                Vec<super::super::super::types::TranscriptEntry>,
                super::super::super::EngineError,
            > {
                unreachable!()
            }
            async fn merge_thread(
                &self,
                _: &str,
            ) -> Result<super::super::super::types::ThreadSummary, super::super::super::EngineError>
            {
                unreachable!()
            }
            async fn merge_thread_with_summary(
                &self,
                _: &str,
                _: Option<&str>,
                _: Option<&str>,
            ) -> Result<super::super::super::types::ThreadSummary, super::super::super::EngineError>
            {
                unreachable!()
            }
            async fn snapshot(
                &self,
            ) -> Result<
                super::super::super::types::SessionSnapshot,
                super::super::super::EngineError,
            > {
                unreachable!()
            }
        }
        assert_eq!(MinimalDefaultPort.server_info().await.unwrap(), None);
    }

    #[tokio::test]
    async fn nested_shadow_copy_inside_outer_git_repo_resolves_to_shadow_primary_root() {
        let temp = tempfile::tempdir().expect("tempdir");
        let outer_git = init_git_repo(&temp.path().join("outer-git"));
        let nested_xdg = outer_git.join(".nested-xdg");
        std::fs::create_dir_all(&nested_xdg).expect("mkdir nested_xdg");
        let _xdg = crate::test_env::isolate_xdg(&nested_xdg).await;

        let plain_ws = temp.path().join("plain-ws");
        std::fs::create_dir_all(&plain_ws).expect("mkdir plain_ws");
        std::fs::write(plain_ws.join("notes.txt"), "hello\n").expect("write notes");
        let canon_plain = std::fs::canonicalize(&plain_ws).expect("canon plain");

        let db_path = temp.path().join("nested_shadow.db");
        let engine = hybrid_engine(&db_path, canon_plain.clone());
        let root_tid = engine
            .focus_or_create_workspace_root(&canon_plain)
            .await
            .expect("create plain root");
        let shadow_path_str = engine
            .ensure_thread_worktree(&root_tid.0.to_string())
            .await
            .expect("create nested shadow");
        let shadow_path = PathBuf::from(&shadow_path_str);
        assert!(
            shadow_path.starts_with(&outer_git),
            "test setup requires shadow {shadow_path_str} inside outer git {}",
            outer_git.display()
        );
        let shadow_sub = shadow_path.join("nested-sub");
        std::fs::create_dir_all(&shadow_sub).expect("mkdir shadow_sub");

        assert_eq!(
            engine.runtime.resolve_canonical_workspace_root(&shadow_path),
            canon_plain
        );
        assert_eq!(
            engine.runtime.resolve_canonical_workspace_root(&shadow_sub),
            canon_plain
        );
        assert_eq!(
            engine
                .focus_or_create_workspace_root(&shadow_path)
                .await
                .expect("focus nested shadow"),
            root_tid
        );
    }

    #[tokio::test]
    async fn focus_or_create_workspace_root_preserves_existing_terminal_root() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _xdg = crate::test_env::isolate_xdg(temp.path()).await;

        let plain_a = temp.path().join("plain-a");
        std::fs::create_dir_all(&plain_a).expect("mkdir plain_a");
        let canon_a = std::fs::canonicalize(&plain_a).expect("canon_a");
        let db_path = temp.path().join("term_preserve.db");

        let engine = hybrid_engine(&db_path, canon_a.clone());
        let term = engine
            .create_terminal(None, None, Some(canon_a.to_str().unwrap()), 24, 80)
            .await
            .expect("create terminal");
        let term_tid: ThreadId = parse_typed_id(&term.thread_id).unwrap();

        let focused = engine
            .focus_or_create_workspace_root(&canon_a)
            .await
            .expect("focus existing terminal root");
        assert_eq!(focused, term_tid);
        assert_eq!(
            engine.list_threads().await.expect("list_threads").len(),
            1,
            "focusing a terminal-only workspace must not inject an unwanted Agent root"
        );

        let plain_b = temp.path().join("plain-b");
        std::fs::create_dir_all(&plain_b).expect("mkdir plain_b");
        let canon_b = std::fs::canonicalize(&plain_b).expect("canon_b");

        assert_eq!(
            engine
                .focus_or_create_workspace_for_mode(&canon_a, grein_core::model::ThreadKind::Terminal)
                .await
                .expect("focus terminal mode on existing"),
            term_tid
        );

        let term_b_tid = engine
            .focus_or_create_workspace_for_mode(&canon_b, grein_core::model::ThreadKind::Terminal)
            .await
            .expect("create terminal root in plain_b");
        assert_ne!(term_b_tid, term_tid);
        let term_b_row = engine
            .runtime
            .storage
            .get_thread(&term_b_tid)
            .unwrap()
            .unwrap();
        assert_eq!(term_b_row.kind, grein_core::model::ThreadKind::Terminal);
        assert_eq!(term_b_row.cwd.as_deref(), canon_b.to_str());

        let agent_a_tid = engine
            .focus_or_create_workspace_for_mode(&canon_a, grein_core::model::ThreadKind::Agent)
            .await
            .expect("explicit agent mode creates agent root");
        assert_ne!(agent_a_tid, term_tid);
        let agent_a_row = engine
            .runtime
            .storage
            .get_thread(&agent_a_tid)
            .unwrap()
            .unwrap();
        assert_eq!(agent_a_row.kind, grein_core::model::ThreadKind::Agent);

        assert!(engine
            .focus_or_create_workspace_for_mode(&canon_a, grein_core::model::ThreadKind::Group)
            .await
            .is_err());
    }
}
