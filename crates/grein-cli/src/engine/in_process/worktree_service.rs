use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use grein_core::model::{Thread, ThreadId, ThreadKind};
use grein_core::port::dto::{EngineStreamEvent, WorktreeDiffStat, WorktreeEntry};
use grein_workspace::allocator::WorkspaceError;
use grein_workspace::worktrees::DiscoveredWorktree;

use super::super::types::{parse_typed_id, storage_err, EngineError};
use super::workspace_roots::{
    is_non_git_prune_error, is_noop_prune_message, read_shadow_primary_root_from_ancestors,
};
use super::EngineRuntime;

impl EngineRuntime {
    fn collect_worktree_search_paths(&self, threads: &[Thread]) -> Vec<PathBuf> {
        let mut paths = Vec::new();
        let mut seen = HashSet::new();
        let mut push_unique = |p: PathBuf| {
            if seen.insert(p.clone()) {
                paths.push(p);
            }
        };
        push_unique(self.cwd.clone());
        for thread in threads {
            if let Some(ws) = thread
                .workspace_root
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                push_unique(PathBuf::from(ws));
            }
            if let Some(cwd) = thread
                .cwd
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                push_unique(PathBuf::from(cwd));
            }
        }
        if let Ok(sessions) = self.active_pty_sessions.lock() {
            for session in sessions.values() {
                if let Some(cwd) = session
                    .snapshot()
                    .cwd
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    push_unique(PathBuf::from(cwd));
                }
                if let Some(os_cwd) = session.live_cwd() {
                    push_unique(os_cwd);
                }
            }
        }
        paths
    }

    pub(super) fn raw_thread_dir(&self, thread: &Thread) -> PathBuf {
        thread
            .cwd
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                thread
                    .workspace_root
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .map(PathBuf::from)
            .unwrap_or_else(|| self.cwd.clone())
    }

    pub(super) async fn effective_thread_dir(&self, thread: &Thread) -> PathBuf {
        let raw = self.raw_thread_dir(thread);
        tokio::fs::canonicalize(&raw).await.unwrap_or(raw)
    }

    pub(super) fn longest_matching_worktree_index(
        thread_dir: &Path,
        toplevel: Option<&Path>,
        discovered: &[DiscoveredWorktree],
    ) -> Option<usize> {
        if let Some(idx) = discovered
            .iter()
            .enumerate()
            .filter(|(_, wt)| thread_dir.starts_with(&wt.path))
            .max_by_key(|(_, wt)| (wt.path.components().count(), wt.path.as_os_str().len()))
            .map(|(idx, _)| idx)
        {
            return Some(idx);
        }
        toplevel.and_then(|top| discovered.iter().position(|wt| wt.path == top))
    }
}

pub(super) struct WorktreeService {
    runtime: Arc<EngineRuntime>,
}

impl WorktreeService {
    pub(super) fn new(runtime: Arc<EngineRuntime>) -> Self {
        Self { runtime }
    }

    pub(super) async fn ensure_thread_worktree(
        &self,
        thread_id: &str,
    ) -> Result<String, EngineError> {
        let tid: ThreadId = parse_typed_id(thread_id)
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
        let canonical_id = tid.0.to_string();
        let thread_id = canonical_id.as_str();
        let initial = self
            .runtime
            .storage
            .get_thread(&tid)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
        if initial.kind == ThreadKind::Group {
            return Err(EngineError::InvalidParams(
                "cannot create a worktree for a group thread".to_string(),
            ));
        }

        let _turn_guard = self.runtime.acquire_thread_turn_lock(thread_id).await?;
        let thread = self
            .runtime
            .storage
            .get_thread(&tid)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;

        let cur_cwd_opt = thread.cwd.clone();
        let workspace_root = self.runtime.resolve_thread_workspace_root(&thread);
        let tid_owned = thread_id.to_string();
        let workspace = Arc::clone(&self.runtime.workspace);
        let worktree_path = tokio::task::spawn_blocking(move || -> Result<PathBuf, EngineError> {
            let cur_path_opt = cur_cwd_opt
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from);
            workspace
                .open_thread_worktree(&workspace_root, &tid_owned, cur_path_opt.as_deref())
                .map_err(|err| match err {
                    WorkspaceError::GitError(msg)
                        if msg.contains("not inside a git repository") =>
                    {
                        EngineError::InvalidParams(msg)
                    }
                    other => EngineError::Transport(format!("failed to create worktree: {other}")),
                })
        })
        .await
        .map_err(|e| EngineError::Transport(format!("worktree task panicked: {e}")))??;

        let canonical = tokio::fs::canonicalize(&worktree_path).await.map_err(|e| {
            EngineError::Transport(format!(
                "failed to canonicalize worktree {}: {e}",
                worktree_path.display()
            ))
        })?;
        let path_str = canonical.to_str().map(ToOwned::to_owned).ok_or_else(|| {
            EngineError::InvalidParams("worktree path is not valid UTF-8".to_string())
        })?;

        let already_inside_worktree = match thread.cwd.as_deref() {
            Some(cur) => {
                let cur_path = Path::new(cur);
                cur_path.starts_with(&canonical)
                    || tokio::fs::canonicalize(cur_path)
                        .await
                        .map(|c| c.starts_with(&canonical))
                        .unwrap_or(false)
            }
            None => false,
        };
        if !already_inside_worktree {
            if thread.kind == ThreadKind::Terminal {
                let old_dims = self.runtime.teardown_active_pty(thread_id, false).await?;
                self.runtime
                    .storage
                    .update_thread_cwd(&tid, Some(&path_str))
                    .map_err(storage_err)?;
                if let Some((rows, cols)) = old_dims {
                    let _ = self
                        .runtime
                        .respawn_terminal_pty(tid, thread_id, PathBuf::from(&path_str), rows, cols)
                        .await?;
                }
            } else {
                self.runtime
                    .storage
                    .update_thread_cwd(&tid, Some(&path_str))
                    .map_err(storage_err)?;
                self.runtime
                    .reset_thread_acp_session(tid, thread_id)
                    .await?;
            }
        }

        let meta = self.runtime.compute_thread_metadata_async().await?;
        self.runtime
            .emit_tui(EngineStreamEvent::ThreadMetadataUpdated { meta });
        Ok(path_str)
    }

    pub(super) async fn list_worktrees(&self) -> Result<Vec<WorktreeEntry>, EngineError> {
        let threads = self.runtime.storage.list_threads().map_err(storage_err)?;
        let search_paths = self.runtime.collect_worktree_search_paths(&threads);
        let preferred_hint = self.runtime.cwd.clone();
        let thread_dirs: Vec<(String, PathBuf)> = threads
            .iter()
            .filter(|t| t.kind != ThreadKind::Group)
            .map(|t| (t.id.0.to_string(), self.runtime.raw_thread_dir(t)))
            .collect();
        let workspace = Arc::clone(&self.runtime.workspace);
        let git_inspector = Arc::clone(&self.runtime.git_inspector);

        tokio::task::spawn_blocking(move || {
            let discovered = workspace.list_worktrees(&search_paths, Some(&preferred_hint));
            let mut attached: Vec<Vec<String>> = vec![Vec::new(); discovered.len()];
            let mut canon_cache: HashMap<PathBuf, PathBuf> = HashMap::new();
            let mut toplevel_cache: HashMap<PathBuf, Option<PathBuf>> = HashMap::new();

            for (tid_str, raw_dir) in thread_dirs {
                let t_dir = canon_cache
                    .entry(raw_dir.clone())
                    .or_insert_with(|| std::fs::canonicalize(&raw_dir).unwrap_or(raw_dir))
                    .clone();
                let toplevel = toplevel_cache
                    .entry(t_dir.clone())
                    .or_insert_with(|| {
                        if read_shadow_primary_root_from_ancestors(&t_dir).is_some() {
                            None
                        } else {
                            git_inspector.resolve_worktree_toplevel(&t_dir)
                        }
                    })
                    .as_deref();
                if let Some(idx) =
                    EngineRuntime::longest_matching_worktree_index(&t_dir, toplevel, &discovered)
                {
                    attached[idx].push(tid_str);
                }
            }

            discovered
                .into_iter()
                .zip(attached)
                .map(|(wt, attached_thread_ids)| WorktreeEntry {
                    repo_root: wt.repo_root.to_string_lossy().into_owned(),
                    repo_name: wt.repo_name,
                    path: wt.path.to_string_lossy().into_owned(),
                    branch: wt.branch,
                    head_short: wt.head_short,
                    is_primary: wt.is_primary,
                    is_detached: wt.is_detached,
                    is_grein_managed: wt.is_grein_managed,
                    dirty_count: wt.dirty_count,
                    added_lines: wt.added_lines,
                    deleted_lines: wt.deleted_lines,
                    attached_thread_ids,
                })
                .collect()
        })
        .await
        .map_err(|e| EngineError::Transport(format!("list_worktrees task panicked: {e}")))
    }

    pub(super) async fn switch_thread_worktree(
        &self,
        thread_id: &str,
        target_path: &str,
    ) -> Result<String, EngineError> {
        let trimmed_target = target_path.trim();
        if trimmed_target.is_empty() {
            return Err(EngineError::InvalidParams(
                "target worktree path must not be empty".to_string(),
            ));
        }

        let tid: ThreadId = parse_typed_id(thread_id)
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
        let canonical_id = tid.0.to_string();
        let thread_id = canonical_id.as_str();
        let initial = self
            .runtime
            .storage
            .get_thread(&tid)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
        if initial.kind == ThreadKind::Group {
            return Err(EngineError::InvalidParams(
                "cannot switch worktree for a group thread".to_string(),
            ));
        }

        let _turn_guard = self.runtime.acquire_thread_turn_lock(thread_id).await?;
        let thread = self
            .runtime
            .storage
            .get_thread(&tid)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;

        let threads = self.runtime.storage.list_threads().map_err(storage_err)?;
        let search_paths = self.runtime.collect_worktree_search_paths(&threads);
        let preferred_hint = self.runtime.cwd.clone();
        let raw_target = PathBuf::from(trimmed_target);
        let cur_cwd = thread
            .cwd
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| self.runtime.cwd.clone());
        let workspace = Arc::clone(&self.runtime.workspace);
        let git_inspector = Arc::clone(&self.runtime.git_inspector);

        let (canonical_target, changed) =
            tokio::task::spawn_blocking(move || -> Result<(PathBuf, bool), EngineError> {
                let canonical_target = std::fs::canonicalize(&raw_target).map_err(|_| {
                    EngineError::InvalidParams(format!(
                        "target worktree path does not exist: {}",
                        raw_target.display()
                    ))
                })?;
                if !canonical_target.is_dir() {
                    return Err(EngineError::InvalidParams(format!(
                        "target worktree path is not a directory: {}",
                        canonical_target.display()
                    )));
                }
                let discovered = workspace.list_worktrees(&search_paths, Some(&preferred_hint));
                if !discovered.iter().any(|wt| wt.path == canonical_target) {
                    return Err(EngineError::InvalidParams(format!(
                        "path is not a registered worktree: {}",
                        canonical_target.display()
                    )));
                }

                let cur_canon = std::fs::canonicalize(&cur_cwd).unwrap_or(cur_cwd);
                let cur_toplevel = if read_shadow_primary_root_from_ancestors(&cur_canon).is_some()
                {
                    None
                } else {
                    git_inspector.resolve_worktree_toplevel(&cur_canon)
                };
                let changed = match cur_toplevel {
                    Some(top) => top != canonical_target,
                    None => cur_canon != canonical_target,
                };
                Ok((canonical_target, changed))
            })
            .await
            .map_err(|e| {
                EngineError::Transport(format!("switch_thread_worktree task panicked: {e}"))
            })??;

        let target_str = canonical_target
            .to_str()
            .map(ToOwned::to_owned)
            .ok_or_else(|| {
                EngineError::InvalidParams("worktree path is not valid UTF-8".to_string())
            })?;

        if changed {
            if thread.kind == ThreadKind::Terminal {
                let old_dims = self.runtime.teardown_active_pty(thread_id, false).await?;
                self.runtime
                    .storage
                    .update_thread_cwd(&tid, Some(&target_str))
                    .map_err(storage_err)?;
                if let Some((rows, cols)) = old_dims {
                    let _ = self
                        .runtime
                        .respawn_terminal_pty(
                            tid,
                            thread_id,
                            PathBuf::from(&target_str),
                            rows,
                            cols,
                        )
                        .await?;
                }
            } else {
                self.runtime
                    .storage
                    .update_thread_cwd(&tid, Some(&target_str))
                    .map_err(storage_err)?;
                self.runtime
                    .reset_thread_acp_session(tid, thread_id)
                    .await?;
            }
        }

        let meta = self.runtime.compute_thread_metadata_async().await?;
        self.runtime
            .emit_tui(EngineStreamEvent::ThreadMetadataUpdated { meta });
        Ok(target_str)
    }

    pub(super) async fn remove_worktree(&self, path: &str, force: bool) -> Result<(), EngineError> {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return Err(EngineError::InvalidParams(
                "worktree path must not be empty".to_string(),
            ));
        }

        let raw_target = PathBuf::from(trimmed);
        let threads = self.runtime.storage.list_threads().map_err(storage_err)?;
        let search_paths = self.runtime.collect_worktree_search_paths(&threads);
        let preferred_hint = self.runtime.cwd.clone();
        let workspace_for_inspect = Arc::clone(&self.runtime.workspace);
        let git_inspector = Arc::clone(&self.runtime.git_inspector);

        let (entry, attached_thread_ids) = tokio::task::spawn_blocking(
            move || -> Result<(DiscoveredWorktree, Vec<String>), EngineError> {
                let canonical_target = std::fs::canonicalize(&raw_target).map_err(|_| {
                    EngineError::InvalidParams(format!(
                        "unknown or missing worktree path: {}",
                        raw_target.display()
                    ))
                })?;
                let discovered =
                    workspace_for_inspect.list_worktrees(&search_paths, Some(&preferred_hint));
                let Some(target_idx) = discovered.iter().position(|wt| wt.path == canonical_target)
                else {
                    return Err(EngineError::InvalidParams(format!(
                        "path is not a registered worktree: {}",
                        canonical_target.display()
                    )));
                };
                let entry = discovered[target_idx].clone();
                if entry.is_primary {
                    return Err(EngineError::InvalidParams(
                        "cannot remove primary repository worktree".to_string(),
                    ));
                }
                if !force {
                    let is_shadow =
                        read_shadow_primary_root_from_ancestors(&canonical_target).is_some();
                    let dirty = if is_shadow {
                        entry.dirty_count > 0 || {
                            let preview = workspace_for_inspect.diff_preview(&canonical_target, 1);
                            !preview.trim().is_empty() && !preview.contains("Clean working tree")
                        }
                    } else {
                        entry.dirty_count > 0
                            || git_inspector
                                .inspect_git_status(&canonical_target)
                                .is_some_and(|st| st.dirty_count > 0)
                    };
                    if dirty {
                        return Err(EngineError::InvalidParams(format!(
                            "worktree {} has uncommitted changes; pass force=true to remove",
                            canonical_target.display()
                        )));
                    }
                }

                let mut attached = Vec::new();
                for thread in &threads {
                    if thread.kind == ThreadKind::Group {
                        continue;
                    }
                    let Some(raw_cwd) = thread
                        .cwd
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        continue;
                    };
                    let raw_path = PathBuf::from(raw_cwd);
                    let canon_cwd = std::fs::canonicalize(&raw_path).unwrap_or(raw_path);
                    let toplevel = if read_shadow_primary_root_from_ancestors(&canon_cwd).is_some()
                    {
                        None
                    } else {
                        git_inspector.resolve_worktree_toplevel(&canon_cwd)
                    };
                    let matched_idx = EngineRuntime::longest_matching_worktree_index(
                        &canon_cwd,
                        toplevel.as_deref(),
                        &discovered,
                    );
                    if matched_idx == Some(target_idx)
                        || (matched_idx.is_none() && canon_cwd.starts_with(&canonical_target))
                    {
                        attached.push(thread.id.0.to_string());
                    }
                }
                attached.sort();
                attached.dedup();
                Ok((entry, attached))
            },
        )
        .await
        .map_err(|e| EngineError::Transport(format!("remove_worktree task panicked: {e}")))??;

        let mut turn_guards = Vec::with_capacity(attached_thread_ids.len());
        for tid_str in &attached_thread_ids {
            turn_guards.push(self.runtime.acquire_thread_turn_lock(tid_str).await?);
        }

        let repo_root_str = entry.repo_root.to_string_lossy().into_owned();
        let mut torn_down_ptys: Vec<(ThreadId, String, (u16, u16))> = Vec::new();
        for tid_str in &attached_thread_ids {
            let Some(tid) = parse_typed_id::<ThreadId>(tid_str) else {
                continue;
            };
            let Some(thread) = self.runtime.storage.get_thread(&tid).map_err(storage_err)? else {
                continue;
            };
            if thread.kind == ThreadKind::Terminal {
                let old_dims = self.runtime.teardown_active_pty(tid_str, false).await?;
                self.runtime
                    .storage
                    .update_thread_cwd(&tid, Some(&repo_root_str))
                    .map_err(storage_err)?;
                if let Some(dims) = old_dims {
                    torn_down_ptys.push((tid, tid_str.clone(), dims));
                }
            } else {
                self.runtime.reset_thread_acp_session(tid, tid_str).await?;
                self.runtime
                    .storage
                    .update_thread_cwd(&tid, Some(&repo_root_str))
                    .map_err(storage_err)?;
            }
        }

        let repo_root_for_rm = entry.repo_root.clone();
        let target_for_rm = entry.path.clone();
        let workspace_for_rm = Arc::clone(&self.runtime.workspace);
        tokio::task::spawn_blocking(move || {
            workspace_for_rm.remove_worktree(&repo_root_for_rm, &target_for_rm, force, false)
        })
        .await
        .map_err(|e| EngineError::Transport(format!("remove_worktree task panicked: {e}")))?
        .map_err(|e| EngineError::InvalidParams(format!("failed to remove worktree: {e}")))?;

        for (tid, tid_str, (rows, cols)) in torn_down_ptys {
            let _ = self
                .runtime
                .respawn_terminal_pty(tid, &tid_str, entry.repo_root.clone(), rows, cols)
                .await?;
        }

        drop(turn_guards);
        let meta = self.runtime.compute_thread_metadata_async().await?;
        self.runtime
            .emit_tui(EngineStreamEvent::ThreadMetadataUpdated { meta });
        Ok(())
    }

    pub(super) async fn worktree_diff_preview(&self, path: &str) -> Result<String, EngineError> {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return Err(EngineError::InvalidParams(
                "worktree path must not be empty".to_string(),
            ));
        }
        let target = PathBuf::from(trimmed);
        let workspace = Arc::clone(&self.runtime.workspace);
        tokio::task::spawn_blocking(move || workspace.diff_preview(&target, 400))
            .await
            .map_err(|e| {
                EngineError::Transport(format!("worktree_diff_preview task panicked: {e}"))
            })
    }

    pub(super) async fn compute_diff_stats(
        &self,
        thread_ids: Option<&[String]>,
    ) -> Result<Vec<WorktreeDiffStat>, EngineError> {
        self.runtime
            .diff_stat_refresh
            .compute_stats_for_threads(thread_ids)
            .await
            .map_err(storage_err)
    }

    pub(super) async fn prune_worktrees(&self) -> Result<String, EngineError> {
        let threads = self.runtime.storage.list_threads().map_err(storage_err)?;
        let roots = self.runtime.collect_unique_workspace_roots(&threads);
        let workspace = Arc::clone(&self.runtime.workspace);
        tokio::task::spawn_blocking(move || -> Result<String, EngineError> {
            let mut pruned_outputs = Vec::new();
            let mut clean_fallback: Option<String> = None;
            for root in roots {
                match workspace.prune_worktrees(&root) {
                    Ok(msg) => {
                        let trimmed = msg.trim();
                        if is_noop_prune_message(trimmed) {
                            if clean_fallback.is_none()
                                || trimmed == "Worktrees clean (nothing to prune)"
                            {
                                clean_fallback = Some(trimmed.to_string());
                            }
                        } else {
                            let owned = trimmed.to_string();
                            if !pruned_outputs.contains(&owned) {
                                pruned_outputs.push(owned);
                            }
                        }
                    }
                    Err(WorkspaceError::GitError(msg)) if is_non_git_prune_error(&msg) => continue,
                    Err(err) => {
                        return Err(EngineError::InvalidParams(format!(
                            "failed to prune worktrees: {err}"
                        )));
                    }
                }
            }
            if !pruned_outputs.is_empty() {
                Ok(pruned_outputs.join("\n"))
            } else {
                Ok(clean_fallback
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "Worktrees clean (nothing to prune)".to_string()))
            }
        })
        .await
        .map_err(|e| EngineError::Transport(format!("prune_worktrees task panicked: {e}")))?
    }
}
