use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

use grein_core::model::{AuthorRole, ConversationNode, Thread, ThreadId, ThreadKind, ThreadStatus};
use grein_core::port::dto::{EngineStreamEvent, HydratedThread, PtyScreenSnapshot};
use grein_workspace::port::TerminalPtyHandle;

use super::super::types::{
    normalize_custom_name, parse_typed_id, storage_err, thread_to_summary, EngineError,
    ThreadSummary, INLINE_PTY_WRITE_MAX_BYTES, PTY_COALESCE_WINDOW, PTY_CWD_POLL_INTERVAL,
};
use super::{EngineRuntime, InProcessEngine};

pub(in crate::engine) struct PtyCwdTrackState {
    session_ptr: usize,
    last_cwd_poll: Option<std::time::Instant>,
    last_synced_cwd: Option<String>,
}

pub(super) fn is_isolated_worktree_path_with_bases(
    path: &Path,
    worktrees_base: &Path,
    shadow_base: &Path,
) -> bool {
    let canon_path = std::fs::canonicalize(path).ok();
    let canon_worktrees = std::fs::canonicalize(worktrees_base).ok();
    let canon_shadow = std::fs::canonicalize(shadow_base).ok();

    let path_variants = std::iter::once(path).chain(canon_path.as_deref());
    let worktree_variants = std::iter::once(worktrees_base).chain(canon_worktrees.as_deref());
    let shadow_variants = std::iter::once(shadow_base).chain(canon_shadow.as_deref());

    for candidate in path_variants {
        for base in worktree_variants.clone() {
            if candidate.starts_with(base)
                || grein_core::paths::extract_worktree_slug_and_subpath_with_base(
                    &candidate.to_string_lossy(),
                    Some(base),
                )
                .is_some()
            {
                return true;
            }
        }
        for base in shadow_variants.clone() {
            if candidate.starts_with(base) {
                return true;
            }
        }
    }
    false
}

pub(super) fn is_isolated_worktree_path(path: &Path) -> bool {
    is_isolated_worktree_path_with_bases(
        path,
        &grein_core::paths::worktrees_base_dir(),
        &grein_core::paths::shadow_base_dir(),
    )
}

fn is_worktree_cwd_with_bases(cwd: &Path, worktrees_base: &Path, shadow_base: &Path) -> bool {
    let canon_cwd = std::fs::canonicalize(cwd).ok();
    for candidate in std::iter::once(cwd).chain(canon_cwd.as_deref()) {
        if let Some(git_root) = candidate.ancestors().find(|dir| dir.join(".git").exists()) {
            if git_root.join(".git").is_file() {
                return true;
            }
        }
    }
    is_isolated_worktree_path_with_bases(cwd, worktrees_base, shadow_base)
}

fn is_worktree_cwd(cwd: &Path) -> bool {
    is_worktree_cwd_with_bases(
        cwd,
        &grein_core::paths::worktrees_base_dir(),
        &grein_core::paths::shadow_base_dir(),
    )
}

impl EngineRuntime {
    fn ensure_pty_notifier_started(self: &Arc<Self>) {
        let maybe_rx = self
            .pty_notify_rx
            .lock()
            .ok()
            .and_then(|mut guard| guard.take());
        let Some(mut rx) = maybe_rx else {
            return;
        };
        let weak_rt: Weak<EngineRuntime> = Arc::downgrade(self);
        let handle = tokio::spawn(async move {
            let mut last_flush: Option<tokio::time::Instant> = None;
            while let Some(first_tid) = rx.recv().await {
                let mut dirty = HashSet::new();
                dirty.insert(first_tid);
                while let Ok(tid) = rx.try_recv() {
                    dirty.insert(tid);
                }
                if let Some(prev_flush) = last_flush {
                    let elapsed = tokio::time::Instant::now().saturating_duration_since(prev_flush);
                    if elapsed < PTY_COALESCE_WINDOW {
                        let deadline = prev_flush + PTY_COALESCE_WINDOW;
                        loop {
                            let remaining =
                                deadline.saturating_duration_since(tokio::time::Instant::now());
                            if remaining.is_zero() {
                                break;
                            }
                            match tokio::time::timeout(remaining, rx.recv()).await {
                                Ok(Some(tid)) => {
                                    dirty.insert(tid);
                                    while let Ok(more) = rx.try_recv() {
                                        dirty.insert(more);
                                    }
                                }
                                Ok(None) => return,
                                Err(_) => break,
                            }
                        }
                    }
                }
                let Some(rt) = weak_rt.upgrade() else {
                    break;
                };
                rt.flush_dirty_pty_threads(dirty);
                last_flush = Some(tokio::time::Instant::now());
            }
        });
        if let Ok(mut guard) = self.pty_notifier_handle.lock() {
            *guard = Some(handle);
        }
    }

    fn flush_dirty_pty_threads(self: &Arc<Self>, dirty: HashSet<String>) {
        let mut cwd_updated = false;
        let now = std::time::Instant::now();
        for thread_id in dirty {
            let session = self
                .active_pty_sessions
                .lock()
                .ok()
                .and_then(|map| map.get(&thread_id).cloned());
            let Some(session) = session else {
                if let Ok(mut track) = self.pty_cwd_track.lock() {
                    track.remove(&thread_id);
                }
                continue;
            };
            let session_ptr = Arc::as_ptr(&session) as *const () as usize;
            let (should_poll_os, prev_synced_cwd) = self
                .pty_cwd_track
                .lock()
                .map(|mut track| {
                    let entry = track.entry(thread_id.clone()).or_insert(PtyCwdTrackState {
                        session_ptr,
                        last_cwd_poll: None,
                        last_synced_cwd: None,
                    });
                    if entry.session_ptr != session_ptr {
                        entry.session_ptr = session_ptr;
                        entry.last_cwd_poll = None;
                        entry.last_synced_cwd = None;
                    }
                    let should_poll = entry
                        .last_cwd_poll
                        .is_none_or(|t| now.saturating_duration_since(t) >= PTY_CWD_POLL_INTERVAL);
                    if should_poll {
                        entry.last_cwd_poll = Some(now);
                    }
                    (should_poll, entry.last_synced_cwd.clone())
                })
                .unwrap_or((true, None));
            if should_poll_os {
                let _ = session.poll_os_cwd();
            }
            let snap = session.snapshot();
            let raw_cwd = snap.cwd.clone();
            let exited = snap.exited;
            let exit_code = snap.exit_code;
            self.emit_tui(EngineStreamEvent::PtyScreenUpdated {
                thread_id: thread_id.clone(),
                snapshot: snap,
            });
            if raw_cwd.is_some() && raw_cwd != prev_synced_cwd {
                if self.sync_pty_cwd_to_storage(&thread_id, &session, raw_cwd.as_deref()) {
                    cwd_updated = true;
                }
                if let Ok(mut track) = self.pty_cwd_track.lock() {
                    if let Some(entry) = track.get_mut(&thread_id) {
                        if entry.session_ptr == session_ptr {
                            entry.last_synced_cwd = raw_cwd;
                        }
                    }
                }
            }
            if exited {
                let newly_exited = self
                    .pty_exited_threads
                    .lock()
                    .map(|mut seen| seen.insert(thread_id.clone()))
                    .unwrap_or(false);
                if newly_exited {
                    if let Some(tid) = parse_typed_id::<ThreadId>(&thread_id) {
                        if self.storage.get_thread(&tid).ok().flatten().is_some() {
                            let _ = self.storage.update_thread_status(&tid, ThreadStatus::Idle);
                        }
                    }
                    self.emit_tui(EngineStreamEvent::PtyExited {
                        thread_id: thread_id.to_string(),
                        exit_code,
                    });
                    self.emit_tui(EngineStreamEvent::ThreadStatusChanged {
                        thread_id,
                        status: "idle".to_string(),
                    });
                }
            }
        }
        if cwd_updated {
            let rt = Arc::clone(self);
            tokio::spawn(async move {
                if let Ok(meta) = rt.compute_thread_metadata_async().await {
                    rt.emit_tui(EngineStreamEvent::ThreadMetadataUpdated { meta });
                }
            });
        }
    }

    fn sync_pty_cwd_to_storage(
        &self,
        thread_id: &str,
        session: &Arc<dyn TerminalPtyHandle>,
        raw_cwd: Option<&str>,
    ) -> bool {
        let Some(raw_dir) = raw_cwd.map(str::trim).filter(|s| !s.is_empty()) else {
            return false;
        };
        let Some(tid) = parse_typed_id::<ThreadId>(thread_id) else {
            return false;
        };
        let raw_path = Path::new(raw_dir);
        if !raw_path.is_dir() {
            return false;
        }
        let Ok(canonical_path) = std::fs::canonicalize(raw_path) else {
            return false;
        };
        let Some(canonical_dir) = canonical_path.to_str() else {
            return false;
        };
        let is_still_current = self
            .active_pty_sessions
            .lock()
            .ok()
            .is_some_and(|map| {
                map.get(thread_id)
                    .is_some_and(|cur| std::ptr::addr_eq(Arc::as_ptr(cur), Arc::as_ptr(session)))
            });
        if !is_still_current {
            return false;
        }
        if let Ok(Some(thread)) = self.storage.get_thread(&tid) {
            if thread.cwd.as_deref() != Some(canonical_dir)
                && self
                    .storage
                    .update_thread_cwd(&tid, Some(canonical_dir))
                    .is_ok()
            {
                return true;
            }
        }
        false
    }

    pub(super) fn resolve_thread_cwd(&self, thread: &Thread) -> PathBuf {
        thread
            .cwd
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .or_else(|| {
                thread
                    .workspace_root
                    .as_deref()
                    .map(str::trim)
                    .filter(|c| !c.is_empty())
                    .map(PathBuf::from)
                    .filter(|p| p.is_dir())
            })
            .unwrap_or_else(|| self.cwd.clone())
    }

    fn expand_leading_tilde(raw: &str, home_dir: Option<&str>) -> Option<PathBuf> {
        let home = home_dir.filter(|h| !h.is_empty())?;
        if raw == "~" {
            return Some(PathBuf::from(home));
        }
        raw.strip_prefix("~/").map(|rest| {
            let trimmed_rest = rest.trim_start_matches('/');
            if trimmed_rest.is_empty() {
                PathBuf::from(home)
            } else {
                PathBuf::from(home).join(trimmed_rest)
            }
        })
    }

    fn resolve_terminal_cwd(
        &self,
        explicit_cwd: Option<&str>,
        parent_thread: Option<&Thread>,
    ) -> Result<String, EngineError> {
        let home_dir = std::env::var("HOME").ok();
        self.resolve_terminal_cwd_with_home(explicit_cwd, parent_thread, home_dir.as_deref())
    }

    pub(in crate::engine) fn resolve_terminal_cwd_with_home(
        &self,
        explicit_cwd: Option<&str>,
        parent_thread: Option<&Thread>,
        home_dir: Option<&str>,
    ) -> Result<String, EngineError> {
        let base_dir = parent_thread
            .map(|p| self.resolve_thread_cwd(p))
            .unwrap_or_else(|| self.cwd.clone());
        let candidate = match explicit_cwd.map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => {
                if let Some(expanded) = Self::expand_leading_tilde(raw, home_dir) {
                    expanded
                } else {
                    let raw_path = Path::new(raw);
                    if raw_path.is_absolute() {
                        raw_path.to_path_buf()
                    } else {
                        base_dir.join(raw_path)
                    }
                }
            }
            None => base_dir,
        };
        if !candidate.is_dir() {
            return Err(EngineError::InvalidParams(format!(
                "terminal cwd does not exist or is not a directory: {}",
                candidate.display()
            )));
        }
        let canonical = std::fs::canonicalize(&candidate).map_err(|e| {
            EngineError::InvalidParams(format!(
                "failed to resolve terminal cwd {}: {e}",
                candidate.display()
            ))
        })?;
        canonical
            .to_str()
            .map(ToOwned::to_owned)
            .ok_or_else(|| EngineError::InvalidParams("terminal cwd is not valid UTF-8".to_string()))
    }

    pub(super) async fn teardown_active_pty(
        &self,
        thread_id: &str,
        clear_pending_size: bool,
    ) -> Result<Option<(u16, u16)>, EngineError> {
        let removed_pty = self
            .active_pty_sessions
            .lock()
            .map_err(|_| EngineError::Storage("pty session map poisoned".to_string()))?
            .remove(thread_id);
        if clear_pending_size || removed_pty.is_some() {
            if let Ok(mut pending) = self.pending_pty_sizes.lock() {
                pending.remove(thread_id);
            }
        }
        if let Ok(mut exited) = self.pty_exited_threads.lock() {
            exited.remove(thread_id);
        }
        if let Ok(mut track) = self.pty_cwd_track.lock() {
            track.remove(thread_id);
        }
        if let Some(pty_session) = removed_pty {
            let snap = pty_session.snapshot();
            let dims = (snap.rows, snap.cols);
            let _ = tokio::task::spawn_blocking(move || drop(pty_session)).await;
            Ok(Some(dims))
        } else {
            Ok(None)
        }
    }

    pub(super) async fn respawn_terminal_pty(
        self: &Arc<Self>,
        tid: ThreadId,
        thread_id: &str,
        cwd: PathBuf,
        rows: u16,
        cols: u16,
    ) -> Result<PtyScreenSnapshot, EngineError> {
        let target_rows = if rows == 0 { 24 } else { rows.max(4) };
        let target_cols = if cols == 0 { 80 } else { cols.max(10) };
        let session = self
            .spawn_pty_for_thread(thread_id, cwd, target_rows, target_cols)
            .await?;
        let _ = self.storage.update_thread_status(&tid, ThreadStatus::Idle);
        let snap = session.snapshot();
        self.emit_tui(EngineStreamEvent::ThreadStatusChanged {
            thread_id: thread_id.to_string(),
            status: "idle".to_string(),
        });
        self.emit_tui(EngineStreamEvent::PtyScreenUpdated {
            thread_id: thread_id.to_string(),
            snapshot: snap.clone(),
        });
        Ok(snap)
    }

    async fn spawn_pty_for_thread(
        self: &Arc<Self>,
        thread_id: &str,
        cwd: PathBuf,
        rows: u16,
        cols: u16,
    ) -> Result<Arc<dyn TerminalPtyHandle>, EngineError> {
        self.ensure_pty_notifier_started();
        let notify_tx = self.pty_notify_tx.clone();
        let tid_for_cb = thread_id.to_string();
        let on_update: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            let _ = notify_tx.send(tid_for_cb.clone());
        });
        let clamped_rows = rows.max(4);
        let clamped_cols = cols.max(10);
        let tid_env = thread_id.to_string();
        let is_wt = is_worktree_cwd(&cwd);
        let spawner = Arc::clone(&self.pty_spawner);
        let session = tokio::task::spawn_blocking(move || {
            let mut extra_env: Vec<(&str, &str)> = vec![("GREIN_THREAD_ID", &tid_env)];
            if is_wt {
                extra_env.push(("GREIN_WORKTREE", "1"));
            }
            spawner.spawn_with_env(
                &cwd,
                clamped_rows,
                clamped_cols,
                None,
                &extra_env,
                on_update,
            )
        })
        .await
        .map_err(|e| EngineError::Transport(format!("PTY spawn task panicked: {e}")))?
        .map_err(|e| EngineError::Transport(format!("failed to spawn PTY session: {e}")))?;

        if let Ok(mut exited) = self.pty_exited_threads.lock() {
            exited.remove(thread_id);
        }
        if let Ok(mut track) = self.pty_cwd_track.lock() {
            track.remove(thread_id);
        }
        if let Ok(mut map) = self.active_pty_sessions.lock() {
            map.insert(thread_id.to_string(), Arc::clone(&session));
        }
        let _ = self.pty_notify_tx.send(thread_id.to_string());
        Ok(session)
    }

    async fn ensure_pty_session(
        self: &Arc<Self>,
        thread_id: &str,
        thread: &Thread,
        rows: u16,
        cols: u16,
    ) -> Result<(Arc<dyn TerminalPtyHandle>, bool), EngineError> {
        if let Some(existing) = self
            .active_pty_sessions
            .lock()
            .map_err(|_| EngineError::Storage("pty session map poisoned".to_string()))?
            .get(thread_id)
            .cloned()
        {
            return Ok((existing, false));
        }

        let _guard = self.acquire_thread_turn_lock(thread_id).await?;
        let fresh_thread = self
            .storage
            .get_thread(&thread.id)
            .map_err(storage_err)?
            .ok_or_else(|| {
                if let Ok(mut state) = self.lock() {
                    state.thread_turn_locks.remove(thread_id);
                }
                EngineError::NotFound(format!("thread {thread_id}"))
            })?;
        let pending_size = {
            let sessions = self
                .active_pty_sessions
                .lock()
                .map_err(|_| EngineError::Storage("pty session map poisoned".to_string()))?;
            if let Some(existing) = sessions.get(thread_id).cloned() {
                return Ok((existing, false));
            }
            self.pending_pty_sizes
                .lock()
                .map_err(|_| EngineError::Storage("pending pty sizes map poisoned".to_string()))?
                .remove(thread_id)
        };

        let (spawn_rows, spawn_cols, used_pending) = match pending_size {
            Some((pending_rows, pending_cols)) => (pending_rows, pending_cols, true),
            None => (
                if rows == 0 { 24 } else { rows },
                if cols == 0 { 80 } else { cols },
                false,
            ),
        };
        let cwd = self.resolve_thread_cwd(&fresh_thread);
        let session = self
            .spawn_pty_for_thread(thread_id, cwd, spawn_rows, spawn_cols)
            .await?;

        let race_pending = self
            .pending_pty_sizes
            .lock()
            .map_err(|_| EngineError::Storage("pending pty sizes map poisoned".to_string()))?
            .remove(thread_id);
        if let Some((later_rows, later_cols)) = race_pending {
            let s_clone = Arc::clone(&session);
            tokio::task::spawn_blocking(move || s_clone.resize(later_rows, later_cols))
                .await
                .map_err(|e| EngineError::Transport(format!("PTY resize task panicked: {e}")))?
                .map_err(|e| EngineError::Transport(format!("PTY resize failed: {e}")))?;
            return Ok((session, true));
        }

        Ok((session, used_pending))
    }

    fn require_terminal_thread(&self, thread_id: &str) -> Result<(ThreadId, Thread), EngineError> {
        let tid: ThreadId = parse_typed_id(thread_id)
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
        let thread = self
            .storage
            .get_thread(&tid)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
        if thread.kind != ThreadKind::Terminal {
            return Err(EngineError::InvalidParams(format!(
                "thread {thread_id} is not a terminal thread"
            )));
        }
        Ok((tid, thread))
    }
}

impl InProcessEngine {
    pub(super) async fn create_terminal_impl(
        &self,
        parent_thread_id: Option<&str>,
        title: Option<&str>,
        cwd: Option<&str>,
        rows: u16,
        cols: u16,
    ) -> Result<ThreadSummary, EngineError> {
        let parent_thread = match parent_thread_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => {
                let parent_tid: ThreadId = parse_typed_id(raw)
                    .ok_or_else(|| EngineError::NotFound(format!("thread {raw}")))?;
                let thread = self
                    .runtime
                    .storage
                    .get_thread(&parent_tid)
                    .map_err(storage_err)?
                    .ok_or_else(|| EngineError::NotFound(format!("thread {raw}")))?;
                Some(thread)
            }
            None => None,
        };

        let resolved_cwd = self
            .runtime
            .resolve_terminal_cwd(cwd, parent_thread.as_ref())?;
        let workspace_root = self.runtime.resolve_terminal_workspace_root(
            cwd,
            &resolved_cwd,
            parent_thread.as_ref(),
        );
        let explicit_custom = normalize_custom_name(title);

        let (parent_node_id, parent_tid_opt, profile_id) = match parent_thread.as_ref() {
            Some(parent) if parent.kind != ThreadKind::Group => {
                let prof = self.runtime.resolve_thread_profile_id(parent);
                (parent.active_leaf_id, Some(parent.id), prof)
            }
            Some(parent) => {
                let root_node = ConversationNode::new_root(AuthorRole::System, "");
                self.runtime
                    .storage
                    .insert_node(&root_node)
                    .map_err(storage_err)?;
                let prof = self.runtime.resolve_thread_profile_id(parent);
                (root_node.id, Some(parent.id), prof)
            }
            None => {
                let default_profile = self.runtime.default_profile_name();
                let resolved_path = PathBuf::from(&resolved_cwd);
                let target_root = workspace_root
                    .as_deref()
                    .map(PathBuf::from)
                    .unwrap_or_else(|| self.runtime.resolve_canonical_workspace_root(&resolved_path));
                let (root_group, group_created) = self.runtime.ensure_profile_root_group(
                    &resolved_path,
                    &target_root,
                    &default_profile,
                )?;
                if group_created {
                    self.runtime.emit_group_created(&root_group);
                }
                let root_node = ConversationNode::new_root(AuthorRole::System, "");
                self.runtime
                    .storage
                    .insert_node(&root_node)
                    .map_err(storage_err)?;
                let prof = root_group
                    .profile_id
                    .clone()
                    .unwrap_or(default_profile);
                (root_node.id, Some(root_group.id), prof)
            }
        };

        let created = self.runtime.insert_new_thread_with_anchor_and_profile(
            parent_node_id,
            "Terminal".to_string(),
            explicit_custom,
            parent_tid_opt,
            ThreadKind::Terminal,
            Some(resolved_cwd.clone()),
            None,
            workspace_root,
            Some(profile_id),
        )?;
        let tid = created.id;
        let tid_str = tid.0.to_string();

        if let Err(err) = self
            .runtime
            .spawn_pty_for_thread(&tid_str, PathBuf::from(&resolved_cwd), rows, cols)
            .await
        {
            if let Ok(mut pending) = self.runtime.pending_pty_sizes.lock() {
                pending.remove(&tid_str);
            }
            let _ = self.runtime.storage.delete_thread(&tid);
            return Err(err);
        }

        let summary = thread_to_summary(&created, false);
        let meta = self.runtime.compute_thread_metadata_async().await?;
        self.runtime
            .emit_tui(EngineStreamEvent::ThreadMetadataUpdated { meta });
        self.runtime.emit_tui(EngineStreamEvent::ThreadCreated {
            thread: HydratedThread {
                id: summary.thread_id.clone(),
                title: summary.title.clone(),
                custom_name: summary.custom_name.clone(),
                agent_provider: summary.agent_provider.clone(),
                turns: Vec::new(),
            },
        });
        Ok(summary)
    }

    pub(super) async fn pty_write_impl(
        &self,
        thread_id: &str,
        bytes: Vec<u8>,
    ) -> Result<(), EngineError> {
        let existing = {
            self.runtime
                .active_pty_sessions
                .lock()
                .map_err(|_| EngineError::Storage("pty session map poisoned".to_string()))?
                .get(thread_id)
                .cloned()
        };
        let session = match existing {
            Some(session) => session,
            None => {
                let (_, thread) = self.runtime.require_terminal_thread(thread_id)?;
                let (session, _) = self
                    .runtime
                    .ensure_pty_session(thread_id, &thread, 24, 80)
                    .await?;
                session
            }
        };

        if bytes.len() <= INLINE_PTY_WRITE_MAX_BYTES {
            match session.try_write_bytes(&bytes) {
                Ok(written) if written == bytes.len() => return Ok(()),
                Ok(written) => {
                    let remaining = bytes[written..].to_vec();
                    return tokio::task::spawn_blocking(move || session.write_bytes(&remaining))
                        .await
                        .map_err(|e| EngineError::Transport(format!("PTY write task panicked: {e}")))?
                        .map_err(|e| EngineError::Transport(format!("PTY write failed: {e}")));
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(err) => {
                    return Err(EngineError::Transport(format!("PTY write failed: {err}")));
                }
            }
        }

        tokio::task::spawn_blocking(move || session.write_bytes(&bytes))
            .await
            .map_err(|e| EngineError::Transport(format!("PTY write task panicked: {e}")))?
            .map_err(|e| EngineError::Transport(format!("PTY write failed: {e}")))
    }

    pub(super) async fn pty_resize_impl(
        &self,
        thread_id: &str,
        rows: u16,
        cols: u16,
    ) -> Result<(), EngineError> {
        let _ = self.runtime.require_terminal_thread(thread_id)?;
        if rows == 0 || cols == 0 {
            return Ok(());
        }
        let target_rows = rows.max(4);
        let target_cols = cols.max(10);
        let session = {
            let sessions = self
                .runtime
                .active_pty_sessions
                .lock()
                .map_err(|_| EngineError::Storage("pty session map poisoned".to_string()))?;
            if let Some(existing) = sessions.get(thread_id).cloned() {
                Some(existing)
            } else {
                self.runtime
                    .pending_pty_sizes
                    .lock()
                    .map_err(|_| {
                        EngineError::Storage("pending pty sizes map poisoned".to_string())
                    })?
                    .insert(thread_id.to_string(), (target_rows, target_cols));
                None
            }
        };
        let Some(session) = session else {
            return Ok(());
        };
        tokio::task::spawn_blocking(move || session.resize(target_rows, target_cols))
            .await
            .map_err(|e| EngineError::Transport(format!("PTY resize task panicked: {e}")))?
            .map_err(|e| EngineError::Transport(format!("PTY resize failed: {e}")))
    }

    pub(super) async fn pty_snapshot_impl(
        &self,
        thread_id: &str,
        rows: u16,
        cols: u16,
    ) -> Result<PtyScreenSnapshot, EngineError> {
        let (_, thread) = self.runtime.require_terminal_thread(thread_id)?;
        let (session, used_pending) = self
            .runtime
            .ensure_pty_session(thread_id, &thread, rows, cols)
            .await?;
        let s_poll = Arc::clone(&session);
        let _ = tokio::task::spawn_blocking(move || s_poll.poll_os_cwd()).await;
        let snap = session.snapshot();
        let final_snap = if !used_pending && rows > 0 && cols > 0 {
            let target_rows = rows.max(4);
            let target_cols = cols.max(10);
            if snap.rows != target_rows || snap.cols != target_cols {
                let s_clone = Arc::clone(&session);
                tokio::task::spawn_blocking(move || s_clone.resize(target_rows, target_cols))
                    .await
                    .map_err(|e| EngineError::Transport(format!("PTY resize task panicked: {e}")))?
                    .map_err(|e| EngineError::Transport(format!("PTY resize failed: {e}")))?;
                session.snapshot()
            } else {
                snap
            }
        } else {
            snap
        };
        if self
            .runtime
            .sync_pty_cwd_to_storage(thread_id, &session, final_snap.cwd.as_deref())
        {
            if let Ok(meta) = self.runtime.compute_thread_metadata_async().await {
                self.runtime
                    .emit_tui(EngineStreamEvent::ThreadMetadataUpdated { meta });
            }
        }
        Ok(final_snap)
    }

    pub(super) async fn pty_scroll_impl(
        &self,
        thread_id: &str,
        delta: isize,
    ) -> Result<PtyScreenSnapshot, EngineError> {
        let (_, thread) = self.runtime.require_terminal_thread(thread_id)?;
        let (session, _) = self
            .runtime
            .ensure_pty_session(thread_id, &thread, 24, 80)
            .await?;
        session.scroll(delta);
        let snap = session.snapshot();
        self.runtime.emit_tui(EngineStreamEvent::PtyScreenUpdated {
            thread_id: thread_id.to_string(),
            snapshot: snap.clone(),
        });
        Ok(snap)
    }

    pub(super) async fn pty_restart_impl(
        &self,
        thread_id: &str,
        rows: u16,
        cols: u16,
    ) -> Result<PtyScreenSnapshot, EngineError> {
        let (tid, _) = self.runtime.require_terminal_thread(thread_id)?;
        let _turn_guard = self.runtime.acquire_thread_turn_lock(thread_id).await?;
        let (_, thread) = self.runtime.require_terminal_thread(thread_id)?;

        let _ = self.runtime.teardown_active_pty(thread_id, true).await?;
        let cwd = self.runtime.resolve_thread_cwd(&thread);
        let snap = self
            .runtime
            .respawn_terminal_pty(tid, thread_id, cwd, rows, cols)
            .await?;
        let meta = self.runtime.compute_thread_metadata_async().await?;
        self.runtime
            .emit_tui(EngineStreamEvent::ThreadMetadataUpdated { meta });
        Ok(snap)
    }
}

#[cfg(test)]
mod tests {
    use super::is_worktree_cwd_with_bases;

    #[test]
    fn test_is_worktree_cwd_detects_git_file_and_xdg_bases() {
        let temp = tempfile::tempdir().expect("tempdir");
        let worktrees_base = temp.path().join("xdg-data/grein/worktrees");
        let shadow_base = temp.path().join("xdg-cache/grein/shadow");

        let plain = temp.path().join("plain");
        std::fs::create_dir_all(&plain).expect("mkdir plain");
        assert!(!is_worktree_cwd_with_bases(&plain, &worktrees_base, &shadow_base));

        let primary_repo = temp.path().join("primary");
        std::fs::create_dir_all(primary_repo.join(".git")).expect("mkdir .git dir");
        assert!(!is_worktree_cwd_with_bases(&primary_repo, &worktrees_base, &shadow_base));

        let linked_wt = temp.path().join("linked");
        std::fs::create_dir_all(&linked_wt).expect("mkdir linked");
        std::fs::write(linked_wt.join(".git"), "gitdir: /tmp/somewhere\n").expect("write .git file");
        assert!(is_worktree_cwd_with_bases(&linked_wt, &worktrees_base, &shadow_base));

        let xdg_wt = worktrees_base.join("repo-0123456789abcdef/feat");
        assert!(is_worktree_cwd_with_bases(&xdg_wt, &worktrees_base, &shadow_base));

        let xdg_shadow = shadow_base.join("plain-0123456789abcdef");
        assert!(is_worktree_cwd_with_bases(&xdg_shadow, &worktrees_base, &shadow_base));

        let generic_wt = std::path::Path::new("/custom/grein/worktrees/repo-0123456789abcdef/feat-a");
        assert!(is_worktree_cwd_with_bases(generic_wt, &worktrees_base, &shadow_base));
    }

    #[cfg(unix)]
    #[test]
    fn test_is_worktree_cwd_detects_canonical_cwd_behind_symlinked_xdg_bases() {
        let temp = tempfile::tempdir().expect("tempdir");
        let real_root = temp.path().join("real");
        let real_shadow_ws = real_root.join("cache/grein/shadow/plain-0123456789abcdef");
        let real_wt_ws = real_root.join("custom-data/worktrees/repo-0123456789abcdef/feat");
        std::fs::create_dir_all(&real_shadow_ws).expect("mkdir real shadow ws");
        std::fs::create_dir_all(&real_wt_ws).expect("mkdir real wt ws");

        let link_root = temp.path().join("link");
        std::os::unix::fs::symlink(&real_root, &link_root).expect("symlink root");

        let symlinked_worktrees_base = link_root.join("custom-data/worktrees");
        let symlinked_shadow_base = link_root.join("cache/grein/shadow");

        let canon_shadow_ws = std::fs::canonicalize(&real_shadow_ws).expect("canon shadow ws");
        assert!(
            is_worktree_cwd_with_bases(
                &canon_shadow_ws,
                &symlinked_worktrees_base,
                &symlinked_shadow_base,
            ),
            "canonicalized shadow cwd {} must match symlinked shadow base {}",
            canon_shadow_ws.display(),
            symlinked_shadow_base.display()
        );

        let canon_wt_ws = std::fs::canonicalize(&real_wt_ws).expect("canon wt ws");
        assert!(
            is_worktree_cwd_with_bases(
                &canon_wt_ws,
                &symlinked_worktrees_base,
                &symlinked_shadow_base,
            ),
            "canonicalized worktree cwd {} must match symlinked worktrees base {}",
            canon_wt_ws.display(),
            symlinked_worktrees_base.display()
        );
    }
}
