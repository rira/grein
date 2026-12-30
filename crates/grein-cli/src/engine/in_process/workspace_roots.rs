use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use grein_core::model::{Thread, ThreadId};
use serde_json::Value;

use super::super::ports::UtcClockPort;
use super::super::types::ChronoUtcClock;
use super::EngineRuntime;

const WORKTREE_ROOT_CACHE_TTL: Duration = Duration::from_secs(5);
const WORKTREE_ROOT_CACHE_MAX_ENTRIES: usize = 256;

pub(super) fn format_utc_timestamp_now() -> String {
    ChronoUtcClock.now_rfc3339()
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
        let key = path.to_path_buf();
        let now = Instant::now();
        if let Ok(cache) = self.worktree_root_cache.lock() {
            if let Some((cached_at, root)) = cache.get(&key) {
                if now.saturating_duration_since(*cached_at) < WORKTREE_ROOT_CACHE_TTL {
                    return root.clone();
                }
            }
        }
        let resolved = if let Some(root) = read_shadow_primary_root_from_ancestors(path) {
            root
        } else if let Some(root) = self.git_inspector.resolve_primary_repo_root(path) {
            canonicalize_lossy(&root)
        } else {
            canonicalize_lossy(path)
        };
        if let Ok(mut cache) = self.worktree_root_cache.lock() {
            if cache.len() >= WORKTREE_ROOT_CACHE_MAX_ENTRIES {
                cache.retain(|_, (ts, _)| {
                    now.saturating_duration_since(*ts) < WORKTREE_ROOT_CACHE_TTL
                });
                if cache.len() >= WORKTREE_ROOT_CACHE_MAX_ENTRIES {
                    cache.clear();
                }
            }
            cache.insert(key, (now, resolved.clone()));
        }
        resolved
    }

    pub(super) fn resolve_canonical_workspace_root_str(&self, path: &Path) -> String {
        self.resolve_canonical_workspace_root(path)
            .to_string_lossy()
            .into_owned()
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

    pub(super) fn thread_matches_workspace_target(
        &self,
        thread: &Thread,
        canonical_cwd: &Path,
        target_root: &Path,
    ) -> bool {
        if thread.remote_target.is_some() {
            return false;
        }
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

    pub(super) fn try_migrate_legacy_for_anchor(&self, anchor: &Path) {
        if self
            .allow_legacy_migration
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            let _ = self.storage.migrate_legacy_workspace_for_cwd(anchor);
        }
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
