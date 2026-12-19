use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use grein_core::error::CoreError;
use grein_core::model::{Thread, ThreadId, ThreadKind};
use grein_core::port::dto::{EngineStreamEvent, WorktreeDiffStat};
use grein_core::port::outbound::SessionRepository;
use grein_core::Result as CoreResult;
use grein_workspace::git_status::RepoGitStatus;
use grein_workspace::port::GitInspectorPort;
use tokio::sync::mpsc;
use tokio::task::AbortHandle;

use super::super::types::parse_typed_id;

const DIFF_STAT_DEBOUNCE_QUIET: Duration = Duration::from_millis(350);
const DIFF_STAT_MAX_BURST_WAIT: Duration = Duration::from_millis(1500);

pub(super) type EventEmitter = Arc<dyn Fn(EngineStreamEvent) + Send + Sync>;

struct DiffStatShared {
    storage: Arc<dyn SessionRepository>,
    git_inspector: Arc<dyn GitInspectorPort>,
    fallback_workspace_root: PathBuf,
    emitter: EventEmitter,
    last_emitted: Mutex<HashMap<String, WorktreeDiffStat>>,
    dirty_threads: Mutex<HashSet<String>>,
}

pub(in crate::engine) struct DiffStatRefreshHost {
    shared: Arc<DiffStatShared>,
    tx: mpsc::UnboundedSender<String>,
    rx: Mutex<Option<mpsc::UnboundedReceiver<String>>>,
    worker: Mutex<Option<AbortHandle>>,
}

impl Drop for DiffStatRefreshHost {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl DiffStatRefreshHost {
    pub(super) fn new(
        storage: Arc<dyn SessionRepository>,
        git_inspector: Arc<dyn GitInspectorPort>,
        fallback_workspace_root: PathBuf,
        emitter: EventEmitter,
    ) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        Self {
            shared: Arc::new(DiffStatShared {
                storage,
                git_inspector,
                fallback_workspace_root,
                emitter,
                last_emitted: Mutex::new(HashMap::new()),
                dirty_threads: Mutex::new(HashSet::new()),
            }),
            tx,
            rx: Mutex::new(Some(rx)),
            worker: Mutex::new(None),
        }
    }

    pub fn on_stream_event(&self, event: &EngineStreamEvent) {
        match event {
            EngineStreamEvent::ThreadDeleted { thread_id, .. } => {
                let canonical = normalize_thread_id(thread_id);
                {
                    let mut last = self
                        .shared
                        .last_emitted
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    last.remove(&canonical);
                    last.remove(thread_id);
                }
                {
                    let mut dirty = self
                        .shared
                        .dirty_threads
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    dirty.remove(&canonical);
                    dirty.remove(thread_id);
                }
            }
            EngineStreamEvent::ToolResult {
                thread_id,
                tool_name,
                is_error,
                ..
            } if !*is_error && !is_readonly_tool_name(tool_name) => {
                self.enqueue_dirty_thread(thread_id);
            }
            EngineStreamEvent::TurnCompleted { thread_id, .. }
            | EngineStreamEvent::TurnCancelled { thread_id, .. }
            | EngineStreamEvent::ShellOutput { thread_id, .. } => {
                self.enqueue_dirty_thread(thread_id);
            }
            _ => {}
        }
    }

    pub(super) async fn compute_stats_for_threads(
        &self,
        filter_thread_ids: Option<&[String]>,
    ) -> CoreResult<Vec<WorktreeDiffStat>> {
        compute_stats_for_threads_shared(&self.shared, filter_thread_ids).await
    }

    pub(super) fn shutdown(&self) {
        let mut guard = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(handle) = guard.take() {
            handle.abort();
        }
    }

    fn enqueue_dirty_thread(&self, thread_id: &str) {
        let canonical = normalize_thread_id(thread_id);
        if canonical.trim().is_empty() {
            return;
        }
        {
            let mut dirty = self
                .shared
                .dirty_threads
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            dirty.insert(canonical.clone());
        }
        let _ = self.tx.send(canonical);
        self.ensure_worker_started();
    }

    fn ensure_worker_started(&self) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let mut worker_guard = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        if worker_guard.as_ref().is_some_and(|h| !h.is_finished()) {
            return;
        }
        let rx_opt = self.rx.lock().unwrap_or_else(|e| e.into_inner()).take();
        let Some(rx) = rx_opt else {
            return;
        };
        let weak_shared = Arc::downgrade(&self.shared);
        let join_handle = handle.spawn(async move {
            run_coalesce_worker(weak_shared, rx).await;
        });
        *worker_guard = Some(join_handle.abort_handle());
    }
}

pub(super) fn is_readonly_tool_name(tool_name: &str) -> bool {
    let trimmed = tool_name.trim();
    if trimmed.is_empty() {
        return false;
    }
    matches!(
        trimmed.to_ascii_lowercase().as_str(),
        "read"
            | "read_file"
            | "get_file"
            | "view_file"
            | "view_file_outline"
            | "view_code_item"
            | "glob"
            | "grep"
            | "grep_search"
            | "find"
            | "find_by_name"
            | "find_files"
            | "list_dir"
            | "list_directory"
            | "list_files"
            | "ls"
            | "search"
            | "search_files"
            | "web_search"
            | "fetch_web_page"
            | "read_url"
            | "read_url_content"
            | "command_status"
    )
}

fn normalize_thread_id(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    parse_typed_id::<ThreadId>(trimmed)
        .map(|tid| tid.0.to_string())
        .unwrap_or_else(|| trimmed.to_string())
}

fn resolve_thread_effective_cwd(thread: &Thread, fallback_workspace_root: &Path) -> PathBuf {
    let raw = thread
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
        .unwrap_or_else(|| fallback_workspace_root.to_path_buf());
    std::fs::canonicalize(&raw).unwrap_or(raw)
}

fn map_git_status_to_diff_stat(
    thread_id: String,
    status: Option<&RepoGitStatus>,
) -> WorktreeDiffStat {
    let files_changed = status.map_or(0, |s| s.dirty_count);
    WorktreeDiffStat {
        thread_id,
        branch: status.and_then(|s| s.branch.clone()),
        files_changed,
        insertions: status.map_or(0, |s| s.added_lines),
        deletions: status.map_or(0, |s| s.deleted_lines),
        dirty: files_changed > 0,
    }
}

async fn compute_stats_for_threads_shared(
    shared: &Arc<DiffStatShared>,
    filter_thread_ids: Option<&[String]>,
) -> CoreResult<Vec<WorktreeDiffStat>> {
    let storage = Arc::clone(&shared.storage);
    let git_inspector = Arc::clone(&shared.git_inspector);
    let fallback_root = shared.fallback_workspace_root.clone();
    let filter_set: Option<HashSet<String>> = filter_thread_ids.map(|ids| {
        ids.iter()
            .map(|id| normalize_thread_id(id))
            .filter(|id| !id.is_empty())
            .collect()
    });

    tokio::task::spawn_blocking(move || {
        if filter_set.as_ref().is_some_and(HashSet::is_empty) {
            return Ok(Vec::new());
        }

        let threads = storage.list_threads()?;
        let mut resolved: Vec<(String, PathBuf)> = Vec::new();
        for thread in &threads {
            if thread.kind == ThreadKind::Group {
                continue;
            }
            let tid_str = thread.id.0.to_string();
            let cwd = resolve_thread_effective_cwd(thread, &fallback_root);
            resolved.push((tid_str, cwd));
        }

        let selected: Vec<(String, PathBuf)> = if let Some(filter) = filter_set.as_ref() {
            let dirty_cwds: HashSet<PathBuf> = resolved
                .iter()
                .filter(|(tid, _)| filter.contains(tid))
                .map(|(_, cwd)| cwd.clone())
                .collect();
            if dirty_cwds.is_empty() {
                return Ok(Vec::new());
            }
            resolved
                .into_iter()
                .filter(|(_, cwd)| dirty_cwds.contains(cwd))
                .collect()
        } else {
            resolved
        };

        let mut git_cache: HashMap<PathBuf, Option<RepoGitStatus>> = HashMap::new();
        let mut stats = Vec::with_capacity(selected.len());
        for (tid_str, cwd) in selected {
            let status = git_cache
                .entry(cwd)
                .or_insert_with_key(|path| git_inspector.inspect_git_status(path))
                .as_ref();
            stats.push(map_git_status_to_diff_stat(tid_str, status));
        }
        Ok(stats)
    })
    .await
    .map_err(|e| CoreError::Internal(format!("diff stat task panicked: {e}")))?
}

async fn run_coalesce_worker(
    weak: Weak<DiffStatShared>,
    mut rx: mpsc::UnboundedReceiver<String>,
) {
    while let Some(first_tid) = rx.recv().await {
        let mut pending_ids = HashSet::new();
        pending_ids.insert(first_tid);
        while let Ok(tid) = rx.try_recv() {
            pending_ids.insert(tid);
        }

        let burst_deadline = tokio::time::Instant::now() + DIFF_STAT_MAX_BURST_WAIT;
        let mut channel_closed = false;
        loop {
            let now = tokio::time::Instant::now();
            if now >= burst_deadline {
                break;
            }
            let wait = DIFF_STAT_DEBOUNCE_QUIET.min(burst_deadline.saturating_duration_since(now));
            match tokio::time::timeout(wait, rx.recv()).await {
                Ok(Some(tid)) => {
                    pending_ids.insert(tid);
                    while let Ok(more) = rx.try_recv() {
                        pending_ids.insert(more);
                    }
                }
                Ok(None) => {
                    channel_closed = true;
                    break;
                }
                Err(_) => break,
            }
        }

        while let Ok(tid) = rx.try_recv() {
            pending_ids.insert(tid);
        }
        let Some(shared) = weak.upgrade() else {
            break;
        };
        {
            let mut dirty = shared
                .dirty_threads
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            for tid in dirty.drain() {
                pending_ids.insert(tid);
            }
        }
        flush_dirty_threads(&shared, &pending_ids).await;
        if channel_closed {
            break;
        }
    }
}

async fn flush_dirty_threads(shared: &Arc<DiffStatShared>, pending_ids: &HashSet<String>) {
    if pending_ids.is_empty() {
        return;
    }
    let ids: Vec<String> = pending_ids.iter().cloned().collect();
    let stats = match compute_stats_for_threads_shared(shared, Some(&ids)).await {
        Ok(s) => s,
        Err(err) => {
            tracing::debug!(error = %err, "failed to compute worktree diff stats");
            return;
        }
    };
    if stats.is_empty() {
        return;
    }
    let changed: Vec<WorktreeDiffStat> = {
        let mut last = shared
            .last_emitted
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut diff = Vec::new();
        for stat in stats {
            if last.get(&stat.thread_id) != Some(&stat) {
                last.insert(stat.thread_id.clone(), stat.clone());
                diff.push(stat);
            }
        }
        diff
    };
    if !changed.is_empty() {
        (shared.emitter)(EngineStreamEvent::WorktreeDiffStatsUpdated { stats: changed });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readonly_tool_classification_is_case_insensitive_and_accurate() {
        for name in [
            "Read",
            "read_file",
            "VIEW_FILE",
            "view_file_outline",
            "view_code_item",
            "Glob",
            "Grep",
            "find",
            "find_by_name",
            "grep_search",
            "list_dir",
            "ls",
            "search",
            "web_search",
            "fetch_web_page",
            "read_url",
            "get_file",
        ] {
            assert!(is_readonly_tool_name(name), "{name} should be readonly");
        }
        for name in ["Write", "write_file", "Edit", "edit_file", "bash", "run_command", ""] {
            assert!(!is_readonly_tool_name(name), "{name} must not be readonly");
        }
    }

    #[test]
    fn maps_repo_git_status_to_worktree_diff_stat() {
        let clean = map_git_status_to_diff_stat("t-1".into(), None);
        assert_eq!(
            clean,
            WorktreeDiffStat {
                thread_id: "t-1".into(),
                branch: None,
                files_changed: 0,
                insertions: 0,
                deletions: 0,
                dirty: false,
            }
        );

        let dirty = map_git_status_to_diff_stat(
            "t-2".into(),
            Some(&RepoGitStatus {
                branch: Some("feat/diff".into()),
                dirty_count: 2,
                is_worktree: true,
                added_lines: 10,
                deleted_lines: 3,
            }),
        );
        assert_eq!(
            dirty,
            WorktreeDiffStat {
                thread_id: "t-2".into(),
                branch: Some("feat/diff".into()),
                files_changed: 2,
                insertions: 10,
                deletions: 3,
                dirty: true,
            }
        );
    }
}
