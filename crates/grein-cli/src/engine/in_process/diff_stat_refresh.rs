use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use grein_core::error::CoreError;
use grein_core::model::{Thread, ThreadId, ThreadKind};
use grein_core::port::dto::{EngineStreamEvent, WorktreeDiffStat};
use grein_core::port::outbound::SessionRepository;
use grein_core::Result as CoreResult;
use grein_workspace::git_status::RepoGitStatus;
use grein_workspace::port::GitInspectorPort;
use tokio::sync::Notify;
use tokio::task::AbortHandle;

use super::super::types::parse_typed_id;

const DIFF_STAT_DEBOUNCE_QUIET: Duration = Duration::from_millis(350);
const DIFF_STAT_MAX_BURST_WAIT: Duration = Duration::from_millis(1500);
const MAX_DELETED_SEQ_ENTRIES: usize = 1024;
const RETAINED_DELETED_SEQ_WINDOW: u64 = 512;

pub(super) type EventEmitter = Arc<dyn Fn(EngineStreamEvent) + Send + Sync>;

#[derive(Default)]
struct DiffStatCache {
    last_emitted: HashMap<String, WorktreeDiffStat>,
    delete_seq: u64,
    deleted_at_seq: HashMap<String, u64>,
}

struct DiffStatShared {
    storage: Arc<dyn SessionRepository>,
    git_inspector: Arc<dyn GitInspectorPort>,
    fallback_workspace_root: PathBuf,
    emitter: EventEmitter,
    cache: Mutex<DiffStatCache>,
    dirty_threads: Mutex<HashSet<String>>,
    notify: Notify,
    shutdown: AtomicBool,
}

pub(in crate::engine) struct DiffStatRefreshHost {
    shared: Arc<DiffStatShared>,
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
        Self {
            shared: Arc::new(DiffStatShared {
                storage,
                git_inspector,
                fallback_workspace_root,
                emitter,
                cache: Mutex::new(DiffStatCache::default()),
                dirty_threads: Mutex::new(HashSet::new()),
                notify: Notify::new(),
                shutdown: AtomicBool::new(false),
            }),
            worker: Mutex::new(None),
        }
    }

    pub fn on_stream_event(&self, event: &EngineStreamEvent) {
        match event {
            EngineStreamEvent::ThreadDeleted { thread_id, .. } => {
                let canonical = normalize_thread_id(thread_id);
                {
                    let mut cache = self
                        .shared
                        .cache
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    cache.delete_seq = cache.delete_seq.saturating_add(1);
                    let seq = cache.delete_seq;
                    if !canonical.is_empty() {
                        cache.deleted_at_seq.insert(canonical.clone(), seq);
                        cache.last_emitted.remove(&canonical);
                    }
                    if !thread_id.is_empty() && thread_id != &canonical {
                        cache.deleted_at_seq.insert(thread_id.clone(), seq);
                        cache.last_emitted.remove(thread_id);
                    }
                    if cache.deleted_at_seq.len() > MAX_DELETED_SEQ_ENTRIES {
                        let cutoff = seq.saturating_sub(RETAINED_DELETED_SEQ_WINDOW);
                        cache
                            .deleted_at_seq
                            .retain(|_, recorded_seq| *recorded_seq > cutoff);
                    }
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

    pub(super) fn trigger_refresh(&self, thread_id: &str) {
        self.enqueue_dirty_thread(thread_id);
    }

    pub(super) async fn compute_stats_for_threads(
        &self,
        filter_thread_ids: Option<&[String]>,
    ) -> CoreResult<Vec<WorktreeDiffStat>> {
        compute_stats_for_threads_shared(&self.shared, filter_thread_ids).await
    }

    pub(super) fn shutdown(&self) {
        self.shared.shutdown.store(true, Ordering::Release);
        self.shared.notify.notify_waiters();
        let mut guard = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(handle) = guard.take() {
            handle.abort();
        }
    }

    fn enqueue_dirty_thread(&self, thread_id: &str) {
        if self.shared.shutdown.load(Ordering::Acquire) {
            return;
        }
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
            dirty.insert(canonical);
        }
        self.shared.notify.notify_one();
        self.ensure_worker_started();
    }

    fn ensure_worker_started(&self) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let mut worker_guard = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        if self.shared.shutdown.load(Ordering::Acquire) {
            return;
        }
        if worker_guard.as_ref().is_some_and(|h| !h.is_finished()) {
            return;
        }
        let weak_shared = Arc::downgrade(&self.shared);
        let join_handle = handle.spawn(async move {
            run_coalesce_worker(weak_shared).await;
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

async fn run_coalesce_worker(weak: Weak<DiffStatShared>) {
    loop {
        let Some(shared) = weak.upgrade() else {
            break;
        };
        if shared.shutdown.load(Ordering::Acquire) {
            break;
        }

        let mut pending_ids: HashSet<String> = {
            let mut dirty = shared
                .dirty_threads
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            dirty.drain().collect()
        };
        if pending_ids.is_empty() {
            shared.notify.notified().await;
            continue;
        }

        let burst_deadline = tokio::time::Instant::now() + DIFF_STAT_MAX_BURST_WAIT;
        loop {
            if shared.shutdown.load(Ordering::Acquire) {
                return;
            }
            let now = tokio::time::Instant::now();
            if now >= burst_deadline {
                break;
            }
            let wait = DIFF_STAT_DEBOUNCE_QUIET.min(burst_deadline.saturating_duration_since(now));
            match tokio::time::timeout(wait, shared.notify.notified()).await {
                Ok(()) => {
                    if shared.shutdown.load(Ordering::Acquire) {
                        return;
                    }
                    let mut dirty = shared
                        .dirty_threads
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    pending_ids.extend(dirty.drain());
                }
                Err(_) => break,
            }
        }

        if shared.shutdown.load(Ordering::Acquire) {
            break;
        }
        {
            let mut dirty = shared
                .dirty_threads
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            pending_ids.extend(dirty.drain());
        }
        flush_dirty_threads(&shared, &pending_ids).await;
    }
}

async fn flush_dirty_threads(shared: &Arc<DiffStatShared>, pending_ids: &HashSet<String>) {
    if pending_ids.is_empty() {
        return;
    }
    let pre_seq = shared
        .cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .delete_seq;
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
        let mut cache = shared.cache.lock().unwrap_or_else(|e| e.into_inner());
        let mut diff = Vec::new();
        for stat in stats {
            if cache
                .deleted_at_seq
                .get(&stat.thread_id)
                .copied()
                .is_some_and(|seq| seq > pre_seq)
            {
                continue;
            }
            if cache.last_emitted.get(&stat.thread_id) != Some(&stat) {
                cache
                    .last_emitted
                    .insert(stat.thread_id.clone(), stat.clone());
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

    struct StubGitInspector {
        status: RepoGitStatus,
        entered: Option<Arc<Notify>>,
        gate: Option<Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>>,
    }

    impl GitInspectorPort for StubGitInspector {
        fn resolve_primary_repo_root(&self, _path: &Path) -> Option<PathBuf> {
            None
        }

        fn resolve_worktree_toplevel(&self, _path: &Path) -> Option<PathBuf> {
            None
        }

        fn inspect_git_status(&self, _path: &Path) -> Option<RepoGitStatus> {
            if let Some(entered) = &self.entered {
                entered.notify_one();
            }
            if let Some(gate) = &self.gate {
                let (lock, cvar) = &**gate;
                let mut open = lock.lock().expect("gate lock");
                while !*open {
                    open = cvar.wait(open).expect("gate wait");
                }
            }
            Some(self.status.clone())
        }

        fn list_workspace_files(&self, _root: &Path, _max_entries: usize) -> Vec<String> {
            Vec::new()
        }
    }

    fn seed_thread(storage: &grein_core::storage::sqlite::SqliteStorage, cwd: &Path) -> String {
        let root = grein_core::model::ConversationNode::new_root(
            grein_core::model::AuthorRole::System,
            "",
        );
        storage.insert_node(&root).expect("insert root node");
        let tid = ThreadId::new();
        let mut thread = Thread::new(
            tid,
            root.id,
            grein_core::model::AnchorId::new(),
            root.id,
            grein_core::model::ThreadStatus::Idle,
        );
        thread.cwd = Some(cwd.to_string_lossy().into_owned());
        storage.insert_thread(&thread).expect("insert thread");
        tid.0.to_string()
    }

    #[tokio::test]
    async fn worker_restarts_cleanly_after_prior_worker_finished() {
        let temp = tempfile::tempdir().expect("tempdir");
        let storage = Arc::new(
            grein_core::storage::sqlite::SqliteStorage::in_memory().expect("in_memory sqlite"),
        );
        let tid = seed_thread(&storage, temp.path());
        let inspector = Arc::new(StubGitInspector {
            status: RepoGitStatus {
                branch: Some("main".into()),
                dirty_count: 1,
                is_worktree: false,
                added_lines: 4,
                deleted_lines: 1,
            },
            entered: None,
            gate: None,
        });
        let (ev_tx, mut ev_rx) = tokio::sync::mpsc::unbounded_channel();
        let emitter: EventEmitter = Arc::new(move |ev| {
            let _ = ev_tx.send(ev);
        });
        let host = DiffStatRefreshHost::new(
            storage,
            inspector,
            temp.path().to_path_buf(),
            emitter,
        );

        let dead_worker = tokio::spawn(async {});
        let dead_abort = dead_worker.abort_handle();
        let _ = dead_worker.await;
        assert!(dead_abort.is_finished(), "prior worker handle must be finished");
        *host.worker.lock().expect("worker lock") = Some(dead_abort);

        host.on_stream_event(&EngineStreamEvent::TurnCompleted {
            thread_id: tid.clone(),
            billed_tokens: None,
        });

        let ev = tokio::time::timeout(Duration::from_secs(2), ev_rx.recv())
            .await
            .expect("timed out waiting for restarted worker")
            .expect("event channel open");
        match ev {
            EngineStreamEvent::WorktreeDiffStatsUpdated { stats } => {
                assert_eq!(stats.len(), 1);
                assert_eq!(stats[0].thread_id, tid);
                assert_eq!(stats[0].files_changed, 1);
                assert_eq!(stats[0].insertions, 4);
                assert_eq!(stats[0].deletions, 1);
            }
            other => panic!("expected WorktreeDiffStatsUpdated, got {other:?}"),
        }
        host.shutdown();
    }

    #[tokio::test]
    async fn thread_deleted_during_in_flight_flush_is_not_emitted_or_cached() {
        let temp = tempfile::tempdir().expect("tempdir");
        let storage = Arc::new(
            grein_core::storage::sqlite::SqliteStorage::in_memory().expect("in_memory sqlite"),
        );
        let tid = seed_thread(&storage, temp.path());
        let entered = Arc::new(Notify::new());
        let gate = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
        let inspector = Arc::new(StubGitInspector {
            status: RepoGitStatus {
                branch: Some("main".into()),
                dirty_count: 2,
                is_worktree: false,
                added_lines: 7,
                deleted_lines: 2,
            },
            entered: Some(Arc::clone(&entered)),
            gate: Some(Arc::clone(&gate)),
        });
        let emitted = Arc::new(Mutex::new(Vec::<EngineStreamEvent>::new()));
        let emitted_sink = Arc::clone(&emitted);
        let emitter: EventEmitter = Arc::new(move |ev| {
            emitted_sink.lock().expect("emitted lock").push(ev);
        });
        let host = Arc::new(DiffStatRefreshHost::new(
            storage,
            inspector,
            temp.path().to_path_buf(),
            emitter,
        ));

        let mut pending = HashSet::new();
        pending.insert(tid.clone());
        let shared = Arc::clone(&host.shared);
        let flush_task = tokio::spawn(async move {
            flush_dirty_threads(&shared, &pending).await;
        });

        tokio::time::timeout(Duration::from_secs(2), entered.notified())
            .await
            .expect("inspect_git_status entered");

        host.on_stream_event(&EngineStreamEvent::ThreadDeleted {
            thread_id: tid.clone(),
            next_active_thread_id: String::new(),
        });

        {
            let (lock, cvar) = &*gate;
            let mut open = lock.lock().expect("gate lock");
            *open = true;
            cvar.notify_all();
        }
        flush_task.await.expect("flush task");

        assert!(
            emitted.lock().expect("emitted lock").is_empty(),
            "deleted thread must not emit WorktreeDiffStatsUpdated after racing with flush"
        );
        let cache = host.shared.cache.lock().expect("cache lock");
        assert!(
            !cache.last_emitted.contains_key(&tid),
            "deleted thread must not be inserted into last_emitted"
        );
        drop(cache);
        host.shutdown();
    }
}
