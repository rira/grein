use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Weak};

use grein_core::model::{ThreadId, ThreadStatus};
use grein_core::port::dto::EngineStreamEvent;
use grein_workspace::port::TerminalPtyHandle;

use super::super::types::{parse_typed_id, PTY_COALESCE_WINDOW, PTY_CWD_POLL_INTERVAL};
use super::EngineRuntime;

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

pub(super) fn is_worktree_cwd_with_bases(
    cwd: &Path,
    worktrees_base: &Path,
    shadow_base: &Path,
) -> bool {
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

impl EngineRuntime {
    pub(super) fn ensure_pty_notifier_started(self: &Arc<Self>) {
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
                rt.flush_dirty_pty_threads(dirty).await;
                last_flush = Some(tokio::time::Instant::now());
            }
        });
        if let Ok(mut guard) = self.pty_notifier_handle.lock() {
            *guard = Some(handle);
        }
    }

    fn is_pty_session_current(
        &self,
        thread_id: &str,
        session: &Arc<dyn TerminalPtyHandle>,
    ) -> bool {
        self.active_pty_sessions.lock().ok().is_some_and(|map| {
            map.get(thread_id)
                .is_some_and(|cur| std::ptr::addr_eq(Arc::as_ptr(cur), Arc::as_ptr(session)))
        })
    }

    async fn flush_dirty_pty_threads(self: &Arc<Self>, dirty: HashSet<String>) {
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
            let track_state = self.active_pty_sessions.lock().ok().and_then(|map| {
                let cur = map.get(&thread_id)?;
                if !std::ptr::addr_eq(Arc::as_ptr(cur), Arc::as_ptr(&session)) {
                    return None;
                }
                Some(
                    self.pty_cwd_track
                        .lock()
                        .map(|mut track| {
                            let entry =
                                track.entry(thread_id.clone()).or_insert(PtyCwdTrackState {
                                    session_ptr,
                                    last_cwd_poll: None,
                                    last_synced_cwd: None,
                                });
                            if entry.session_ptr != session_ptr {
                                entry.session_ptr = session_ptr;
                                entry.last_cwd_poll = None;
                                entry.last_synced_cwd = None;
                            }
                            let should_poll = entry.last_cwd_poll.is_none_or(|t| {
                                now.saturating_duration_since(t) >= PTY_CWD_POLL_INTERVAL
                            });
                            if should_poll {
                                entry.last_cwd_poll = Some(now);
                            }
                            (should_poll, entry.last_synced_cwd.clone())
                        })
                        .unwrap_or((true, None)),
                )
            });
            let Some((should_poll_os, prev_synced_cwd)) = track_state else {
                drop(tokio::task::spawn_blocking(move || drop(session)));
                continue;
            };
            let snap = if should_poll_os {
                let sess = Arc::clone(&session);
                match tokio::task::spawn_blocking(move || {
                    let _ = sess.poll_os_cwd();
                    sess.snapshot()
                })
                .await
                {
                    Ok(snap) => snap,
                    Err(_) => {
                        drop(tokio::task::spawn_blocking(move || drop(session)));
                        continue;
                    }
                }
            } else {
                session.snapshot()
            };
            if !self.is_pty_session_current(&thread_id, &session) {
                drop(tokio::task::spawn_blocking(move || drop(session)));
                continue;
            }
            let raw_cwd = snap.cwd.clone();
            let exited = snap.exited;
            let exit_code = snap.exit_code;
            self.emit_tui(EngineStreamEvent::PtyScreenUpdated {
                thread_id: thread_id.clone(),
                snapshot: snap,
            });
            if raw_cwd.is_some() && raw_cwd != prev_synced_cwd {
                let rt = Arc::clone(self);
                let tid = thread_id.clone();
                let sess = Arc::clone(&session);
                let cwd_arg = raw_cwd.clone();
                let sync_res = tokio::task::spawn_blocking(move || {
                    rt.sync_pty_cwd_to_storage(&tid, &sess, cwd_arg.as_deref())
                })
                .await;
                let Ok(synced) = sync_res else {
                    continue;
                };
                if synced {
                    cwd_updated = true;
                }
                if let Ok(map) = self.active_pty_sessions.lock() {
                    if map.get(&thread_id).is_some_and(|cur| {
                        std::ptr::addr_eq(Arc::as_ptr(cur), Arc::as_ptr(&session))
                    }) {
                        if let Ok(mut track) = self.pty_cwd_track.lock() {
                            if let Some(entry) = track.get_mut(&thread_id) {
                                if entry.session_ptr == session_ptr {
                                    entry.last_synced_cwd = raw_cwd;
                                }
                            }
                        }
                    }
                }
            }
            if exited {
                let newly_exited = self.active_pty_sessions.lock().ok().and_then(|map| {
                    let cur = map.get(&thread_id)?;
                    if !std::ptr::addr_eq(Arc::as_ptr(cur), Arc::as_ptr(&session)) {
                        return None;
                    }
                    Some(
                        self.pty_exited_threads
                            .lock()
                            .map(|mut seen| seen.insert(thread_id.clone()))
                            .unwrap_or(false),
                    )
                });
                let Some(newly_exited) = newly_exited else {
                    drop(tokio::task::spawn_blocking(move || drop(session)));
                    continue;
                };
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
                        thread_id: thread_id.clone(),
                        status: "idle".to_string(),
                    });
                }
            }
            if !self.is_pty_session_current(&thread_id, &session) {
                drop(tokio::task::spawn_blocking(move || drop(session)));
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

    pub(super) fn sync_pty_cwd_to_storage(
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
        if !self.is_pty_session_current(thread_id, session) {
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
}
