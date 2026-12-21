use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use grein_core::port::dto::{
    EngineStreamEvent, SubagentSnapshot, SubagentStatus, SubagentTranscriptEntry,
    SubagentTranscriptSnapshot,
};
use tokio::sync::Notify;

use super::claude_parser::{
    apply_claude_delta, extract_agent_id_from_path, extract_claude_agent_id_hint,
    locate_session_subagents_dirs,
};
use super::parser::{read_complete_lines_from, subagent_key};
use super::retention::{now_epoch_ms, retention_sort_key, MAX_SUBAGENTS_PER_THREAD};
use super::{
    noop_emitter, EventEmitter, SubagentObserverPort, DEFAULT_POLL_INTERVAL,
    DEFAULT_STALE_QUIET_THRESHOLD,
};

pub(super) const MAX_CLAUDE_PROJECT_DIRS: usize = 512;
const STALE_FILE_GRACE: Duration = Duration::from_secs(30);

pub(crate) fn encode_claude_project_dir(cwd: &str) -> String {
    let trimmed = cwd.trim();
    let normalized = if trimmed.len() > 1 {
        trimmed.trim_end_matches(['/', '\\'])
    } else {
        trimmed
    };
    normalized
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect()
}

#[derive(Debug, Clone)]
pub(super) struct ClaudeSubagentEntry {
    pub(super) thread_id: String,
    pub(super) snapshot: SubagentSnapshot,
    pub(super) prompt: Option<String>,
    pub(super) hint_agent_id: Option<String>,
    pub(super) linked_agent_id: Option<String>,
    pub(super) linked_path: Option<PathBuf>,
    pub(super) entries: Vec<SubagentTranscriptEntry>,
    pub(super) truncated: bool,
    pub(super) transcript_seq: u64,
    pub(super) has_rich_log: bool,
    pub(super) generation: u64,
    pub(super) order_seq: u64,
    pub(super) completed_at_ms: Option<u64>,
    pub(super) last_activity_at: SystemTime,
    pub(super) final_polled: bool,
    pub(super) tool_names: HashMap<String, String>,
}

#[derive(Debug, Default)]
pub(super) struct ClaudeFileCursor {
    pub(super) offset: u64,
    pub(super) first_prompt: Option<String>,
    pub(super) session_id: Option<String>,
}

pub(super) struct ClaudeObserverState {
    pub(super) entries: HashMap<String, ClaudeSubagentEntry>,
    pub(super) agent_to_subagent: HashMap<(String, String), String>,
    pub(super) file_cursors: HashMap<PathBuf, ClaudeFileCursor>,
    pub(super) thread_to_session: HashMap<String, String>,
    pub(super) session_to_thread: HashMap<String, String>,
    pub(super) thread_to_cwd: HashMap<String, String>,
    pub(super) next_gen: u64,
    pub(super) polling_active: bool,
    pub(super) shut_down: bool,
    pub(super) created_at: SystemTime,
}

impl ClaudeObserverState {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            agent_to_subagent: HashMap::new(),
            file_cursors: HashMap::new(),
            thread_to_session: HashMap::new(),
            session_to_thread: HashMap::new(),
            thread_to_cwd: HashMap::new(),
            next_gen: 1,
            polling_active: false,
            shut_down: false,
            created_at: SystemTime::now(),
        }
    }

    fn has_running(&self) -> bool {
        self.entries
            .values()
            .any(|e| e.snapshot.status == SubagentStatus::Running)
    }
}

struct ClaudeShared {
    projects_root: PathBuf,
    emit: Mutex<EventEmitter>,
    emitter_attached: AtomicBool,
    poll_interval: Duration,
    stale_quiet_threshold: Mutex<Duration>,
    poll_mutex: Mutex<()>,
    state: Mutex<ClaudeObserverState>,
    shutdown_notify: Arc<Notify>,
    poll_handle: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

pub(super) struct DiscoveredAgentDelta {
    pub(super) thread_id: String,
    pub(super) session_id: String,
    pub(super) agent_id: String,
    pub(super) path: PathBuf,
    pub(super) new_offset: u64,
    pub(super) lines: Vec<String>,
    pub(super) modified_at: Option<SystemTime>,
}

pub struct ClaudeSubagentObserver {
    shared: Arc<ClaudeShared>,
}

impl ClaudeSubagentObserver {
    pub fn default_projects_root() -> Option<PathBuf> {
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".claude").join("projects"))
    }

    pub fn unattached_default() -> Arc<Self> {
        let root = Self::default_projects_root()
            .unwrap_or_else(|| grein_core::paths::state_base_dir().join("claude_projects_missing"));
        Self::unattached(root)
    }

    pub fn unattached(projects_root: PathBuf) -> Arc<Self> {
        Self::with_timings_inner(
            projects_root,
            noop_emitter(),
            false,
            DEFAULT_POLL_INTERVAL,
            DEFAULT_STALE_QUIET_THRESHOLD,
        )
    }

    pub fn new(projects_root: PathBuf, emit: EventEmitter) -> Arc<Self> {
        Self::with_timings_inner(
            projects_root,
            emit,
            true,
            DEFAULT_POLL_INTERVAL,
            DEFAULT_STALE_QUIET_THRESHOLD,
        )
    }

    pub fn with_timings(
        projects_root: PathBuf,
        emit: EventEmitter,
        poll_interval: Duration,
        stale_quiet_threshold: Duration,
    ) -> Arc<Self> {
        Self::with_timings_inner(projects_root, emit, true, poll_interval, stale_quiet_threshold)
    }

    fn with_timings_inner(
        projects_root: PathBuf,
        emit: EventEmitter,
        emitter_attached: bool,
        poll_interval: Duration,
        stale_quiet_threshold: Duration,
    ) -> Arc<Self> {
        let shared = Arc::new(ClaudeShared {
            projects_root,
            emit: Mutex::new(emit),
            emitter_attached: AtomicBool::new(emitter_attached),
            poll_interval,
            stale_quiet_threshold: Mutex::new(stale_quiet_threshold),
            poll_mutex: Mutex::new(()),
            state: Mutex::new(ClaudeObserverState::new()),
            shutdown_notify: Arc::new(Notify::new()),
            poll_handle: Mutex::new(None),
        });
        Arc::new(Self { shared })
    }

    pub fn poll_once(&self) {
        if tokio::runtime::Handle::try_current()
            .is_ok_and(|h| h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread)
        {
            tokio::task::block_in_place(|| self.shared.poll_once_blocking());
        } else {
            self.shared.poll_once_blocking();
        }
    }
}

impl Drop for ClaudeSubagentObserver {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl ClaudeShared {
    fn emit_event(&self, event: EngineStreamEvent) {
        let emitter = self
            .emit
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        (emitter)(event);
    }

    fn emit_removed(&self, removed: Vec<(String, String)>) {
        for (thread_id, subagent_id) in removed {
            self.emit_event(EngineStreamEvent::SubagentRemoved {
                thread_id,
                subagent_id,
            });
        }
    }

    fn spawn_poller(self: &Arc<Self>) {
        if tokio::runtime::Handle::try_current().is_err() {
            let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
            guard.polling_active = false;
            return;
        }
        let shared = Arc::clone(self);
        let handle = tokio::spawn(async move {
            loop {
                let s = Arc::clone(&shared);
                let _ = tokio::task::spawn_blocking(move || {
                    s.poll_once_blocking();
                })
                .await;

                let should_stop = {
                    let mut guard = shared.state.lock().unwrap_or_else(|p| p.into_inner());
                    if guard.shut_down || !guard.has_running() {
                        guard.polling_active = false;
                        true
                    } else {
                        false
                    }
                };
                if should_stop {
                    break;
                }

                tokio::select! {
                    _ = tokio::time::sleep(shared.poll_interval) => {}
                    _ = shared.shutdown_notify.notified() => {
                        let mut guard = shared.state.lock().unwrap_or_else(|p| p.into_inner());
                        guard.polling_active = false;
                        break;
                    }
                }
            }
        });
        if let Ok(mut handle_guard) = self.poll_handle.lock() {
            *handle_guard = Some(handle);
        }
    }

    fn spawn_drain_poll(self: &Arc<Self>) {
        if !self.emitter_attached.load(Ordering::Acquire) {
            return;
        }
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let shared = Arc::clone(self);
            handle.spawn(async move {
                let _ = tokio::task::spawn_blocking(move || {
                    shared.poll_once_blocking();
                })
                .await;
            });
        } else {
            self.poll_once_blocking();
        }
    }

    fn poll_once_blocking(self: &Arc<Self>) {
        let _poll_guard = self.poll_mutex.lock().unwrap_or_else(|p| p.into_inner());
        let (created_at, targets, file_offsets, linked_paths, terminal_candidates) = {
            let guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if guard.shut_down || guard.entries.is_empty() {
                return;
            }
            let active_threads: HashSet<&str> =
                guard.entries.values().map(|e| e.thread_id.as_str()).collect();
            let targets: Vec<(String, String, Option<String>)> = active_threads
                .into_iter()
                .filter_map(|tid| {
                    guard.thread_to_session.get(tid).map(|sid| {
                        (
                            tid.to_string(),
                            sid.clone(),
                            guard.thread_to_cwd.get(tid).cloned(),
                        )
                    })
                })
                .collect();
            let file_offsets: HashMap<PathBuf, u64> = guard
                .file_cursors
                .iter()
                .map(|(p, c)| (p.clone(), c.offset))
                .collect();
            let linked_paths: HashSet<PathBuf> = guard
                .entries
                .values()
                .filter_map(|e| e.linked_path.clone())
                .collect();
            let terminal_candidates: Vec<(String, u64)> = guard
                .entries
                .iter()
                .filter(|(_, e)| {
                    e.snapshot.status != SubagentStatus::Running
                        && !e.final_polled
                        && guard.thread_to_session.contains_key(&e.thread_id)
                })
                .map(|(k, e)| (k.clone(), e.order_seq))
                .collect();
            (
                guard.created_at,
                targets,
                file_offsets,
                linked_paths,
                terminal_candidates,
            )
        };

        if targets.is_empty() || !self.projects_root.is_dir() {
            return;
        }

        let cutoff = created_at
            .checked_sub(STALE_FILE_GRACE)
            .unwrap_or(SystemTime::UNIX_EPOCH);
        let mut discovered_deltas = Vec::new();
        let mut seen_paths = HashSet::new();

        for (thread_id, session_id, cwd_opt) in targets {
            let subagents_dirs =
                locate_session_subagents_dirs(&self.projects_root, &session_id, cwd_opt.as_deref());
            for dir in subagents_dirs {
                let Ok(read_dir) = fs::read_dir(&dir) else {
                    continue;
                };
                for entry in read_dir.flatten() {
                    let path = entry.path();
                    if !seen_paths.insert(path.clone()) {
                        continue;
                    }
                    let Some(agent_id) = extract_agent_id_from_path(&path) else {
                        continue;
                    };
                    let Ok(meta) = fs::metadata(&path) else {
                        continue;
                    };
                    if !meta.is_file() {
                        continue;
                    }
                    let modified_at = meta.modified().ok();
                    if !linked_paths.contains(&path)
                        && modified_at.is_some_and(|mt| mt < cutoff)
                    {
                        continue;
                    }
                    let prev_offset = file_offsets.get(&path).copied().unwrap_or(0);
                    let (new_offset, lines) = read_complete_lines_from(&path, prev_offset);
                    if lines.is_empty() && new_offset == prev_offset {
                        continue;
                    }
                    discovered_deltas.push(DiscoveredAgentDelta {
                        thread_id: thread_id.clone(),
                        session_id: session_id.clone(),
                        agent_id,
                        path,
                        new_offset,
                        lines,
                        modified_at,
                    });
                }
            }
        }

        if discovered_deltas.is_empty() && terminal_candidates.is_empty() {
            return;
        }

        let mut events_to_emit = Vec::new();
        {
            let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if guard.shut_down {
                return;
            }
            for delta in discovered_deltas {
                apply_claude_delta(&mut guard, delta, &mut events_to_emit);
            }
            for (k, expected_seq) in terminal_candidates {
                if let Some(entry) = guard.entries.get_mut(&k) {
                    if entry.snapshot.status != SubagentStatus::Running
                        && entry.order_seq == expected_seq
                    {
                        entry.final_polled = true;
                    }
                }
            }
        }

        for ev in events_to_emit {
            self.emit_event(ev);
        }
    }
}

fn enforce_claude_retention_locked(
    guard: &mut ClaudeObserverState,
    thread_id: &str,
) -> Vec<(String, String)> {
    let mut ranked: Vec<(String, _)> = guard
        .entries
        .iter()
        .filter(|(_, e)| e.thread_id == thread_id)
        .map(|(k, e)| {
            (
                k.clone(),
                retention_sort_key(
                    e.snapshot.status,
                    e.snapshot.started_at_ms,
                    e.completed_at_ms,
                    e.order_seq,
                ),
            )
        })
        .collect();
    if ranked.len() <= MAX_SUBAGENTS_PER_THREAD {
        return Vec::new();
    }
    ranked.sort_by_key(|(_, r)| *r);
    let mut evicted = Vec::new();
    for (key, _) in ranked.into_iter().skip(MAX_SUBAGENTS_PER_THREAD) {
        if let Some(entry) = guard.entries.remove(&key) {
            if let Some(aid) = entry.linked_agent_id {
                guard.agent_to_subagent.retain(|(_, id), v| !(id == &aid && v == &key));
            }
            if let Some(path) = entry.linked_path {
                guard.file_cursors.remove(&path);
            }
            evicted.push((entry.thread_id, entry.snapshot.id));
        }
    }
    evicted
}

#[async_trait::async_trait]
impl SubagentObserverPort for ClaudeSubagentObserver {
    fn attach_emitter(&self, emit: EventEmitter) {
        *self.shared.emit.lock().unwrap_or_else(|p| p.into_inner()) = emit;
        self.shared.emitter_attached.store(true, Ordering::Release);
    }

    fn accepts_claude_subagents(&self) -> bool {
        true
    }

    fn register_subagent(&self, thread_id: &str, snapshot: SubagentSnapshot) {
        let (should_spawn, evicted) = {
            let mut guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
            if guard.shut_down {
                return;
            }
            let gen_id = guard.next_gen;
            guard.next_gen += 1;
            let key = subagent_key(thread_id, &snapshot.id);
            let completed_at_ms = (snapshot.status != SubagentStatus::Running).then(now_epoch_ms);
            if let Some(existing) = guard.entries.get_mut(&key) {
                existing.snapshot = snapshot;
                existing.order_seq = gen_id;
                existing.completed_at_ms = completed_at_ms;
                existing.last_activity_at = SystemTime::now();
                existing.final_polled = false;
            } else {
                guard.entries.insert(
                    key,
                    ClaudeSubagentEntry {
                        thread_id: thread_id.to_string(),
                        snapshot,
                        prompt: None,
                        hint_agent_id: None,
                        linked_agent_id: None,
                        linked_path: None,
                        entries: Vec::new(),
                        truncated: false,
                        transcript_seq: 0,
                        has_rich_log: false,
                        generation: gen_id,
                        order_seq: gen_id,
                        completed_at_ms,
                        last_activity_at: SystemTime::now(),
                        final_polled: false,
                        tool_names: HashMap::new(),
                    },
                );
            }
            let evicted = enforce_claude_retention_locked(&mut guard, thread_id);
            let should_spawn = if !guard.polling_active && guard.has_running() {
                guard.polling_active = true;
                true
            } else {
                false
            };
            (should_spawn, evicted)
        };
        self.shared.emit_removed(evicted);
        if should_spawn {
            self.shared.spawn_poller();
        }
    }

    fn note_subagent_prompt(&self, thread_id: &str, subagent_id: &str, prompt: &str) {
        let trimmed = prompt.trim();
        if trimmed.is_empty() {
            return;
        }
        let key = subagent_key(thread_id, subagent_id);
        let mut guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(entry) = guard.entries.get_mut(&key) {
            entry.prompt = Some(trimmed.to_string());
        }
    }

    fn note_layer1_transcript_seq(&self, thread_id: &str, subagent_id: &str, seq: u64) {
        let key = subagent_key(thread_id, subagent_id);
        let mut guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(entry) = guard.entries.get_mut(&key) {
            if seq > entry.transcript_seq {
                entry.transcript_seq = seq;
            }
        }
    }

    fn has_linked_transcript(&self, thread_id: &str, subagent_id: &str) -> bool {
        let key = subagent_key(thread_id, subagent_id);
        let guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
        guard
            .entries
            .get(&key)
            .is_some_and(|e| e.linked_path.is_some() && e.has_rich_log)
    }

    fn ingest_tool_output(&self, thread_id: &str, subagent_id: &str, output: &str) {
        let Some(agent_id) = extract_claude_agent_id_hint(output) else {
            return;
        };
        let key = subagent_key(thread_id, subagent_id);
        let mut guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(entry) = guard.entries.get_mut(&key) {
            entry.hint_agent_id = Some(agent_id);
        }
    }

    fn update_activity_if_unlinked(&self, thread_id: &str, subagent_id: &str, activity: &str) {
        let key = subagent_key(thread_id, subagent_id);
        let updated = {
            let mut guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
            let next_seq = guard.next_gen;
            let Some(entry) = guard.entries.get_mut(&key) else {
                return;
            };
            if entry.linked_agent_id.is_some()
                || entry.snapshot.status != SubagentStatus::Running
                || entry.snapshot.activity.as_deref() == Some(activity)
            {
                return;
            }
            entry.snapshot.activity = Some(activity.to_string());
            entry.last_activity_at = SystemTime::now();
            entry.order_seq = next_seq;
            let snap = entry.snapshot.clone();
            guard.next_gen = next_seq + 1;
            snap
        };
        self.shared.emit_event(EngineStreamEvent::SubagentUpdated {
            thread_id: thread_id.to_string(),
            subagent: updated,
        });
    }

    fn is_confirmed_running(&self, thread_id: &str, subagent_id: &str) -> bool {
        let key = subagent_key(thread_id, subagent_id);
        let guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
        guard.entries.get(&key).is_some_and(|e| {
            e.snapshot.status == SubagentStatus::Running && e.linked_path.is_some()
        })
    }

    fn mark_terminal(
        &self,
        thread_id: &str,
        subagent_id: &str,
        status: SubagentStatus,
        activity: Option<String>,
    ) {
        let key = subagent_key(thread_id, subagent_id);
        let mut guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
        let next_seq = guard.next_gen;
        let Some(entry) = guard.entries.get_mut(&key) else {
            return;
        };
        if entry.snapshot.status != SubagentStatus::Running && entry.snapshot.status == status {
            return;
        }
        entry.snapshot.status = status;
        entry.snapshot.activity = Some(activity.unwrap_or_else(|| match status {
            SubagentStatus::Completed => "done".to_string(),
            SubagentStatus::Failed => "failed".to_string(),
            SubagentStatus::Running => "running".to_string(),
        }));
        entry.completed_at_ms = (status != SubagentStatus::Running).then(now_epoch_ms);
        entry.order_seq = next_seq;
        entry.last_activity_at = SystemTime::now();
        entry.final_polled = false;
        guard.next_gen = next_seq + 1;
        let should_drain = !guard.shut_down && guard.thread_to_session.contains_key(thread_id);
        let evicted = enforce_claude_retention_locked(&mut guard, thread_id);
        drop(guard);
        self.shared.emit_removed(evicted);
        if should_drain {
            self.shared.spawn_drain_poll();
        }
    }

    fn clear_thread_subagents(&self, thread_id: &str) {
        let removed = {
            let mut guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
            let keys: Vec<String> = guard
                .entries
                .iter()
                .filter(|(_, e)| e.thread_id == thread_id)
                .map(|(k, _)| k.clone())
                .collect();
            let mut out = Vec::new();
            for k in keys {
                if let Some(entry) = guard.entries.remove(&k) {
                    if let Some(aid) = entry.linked_agent_id {
                        guard.agent_to_subagent.retain(|(_, id), v| !(id == &aid && v == &k));
                    }
                    if let Some(path) = entry.linked_path {
                        guard.file_cursors.remove(&path);
                    }
                    out.push((entry.thread_id, entry.snapshot.id));
                }
            }
            out
        };
        self.shared.emit_removed(removed);
    }

    fn clear_thread(&self, thread_id: &str) {
        self.clear_thread_subagents(thread_id);
        let mut guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(sid) = guard.thread_to_session.remove(thread_id) {
            if guard.session_to_thread.get(&sid).map(String::as_str) == Some(thread_id) {
                guard.session_to_thread.remove(&sid);
            }
        }
        guard.thread_to_cwd.remove(thread_id);
    }

    fn bind_thread_session(&self, thread_id: &str, session_id: &str, cwd: Option<&str>) {
        if thread_id.trim().is_empty() || session_id.trim().is_empty() {
            return;
        }
        let mut guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(prev_sid) = guard
            .thread_to_session
            .insert(thread_id.to_string(), session_id.to_string())
        {
            if prev_sid != session_id
                && guard.session_to_thread.get(&prev_sid).map(String::as_str) == Some(thread_id)
            {
                guard.session_to_thread.remove(&prev_sid);
            }
        }
        guard
            .session_to_thread
            .insert(session_id.to_string(), thread_id.to_string());
        if let Some(dir) = cwd.map(str::trim).filter(|s| !s.is_empty()) {
            guard
                .thread_to_cwd
                .insert(thread_id.to_string(), dir.to_string());
        }
    }

    fn poll_now(&self) {
        self.poll_once();
    }

    fn subagent_status(&self, thread_id: &str, subagent_id: &str) -> Option<SubagentStatus> {
        let key = subagent_key(thread_id, subagent_id);
        let guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
        guard.entries.get(&key).map(|e| e.snapshot.status)
    }

    fn list_subagents(&self, thread_id: &str) -> Vec<SubagentSnapshot> {
        let guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
        let mut items: Vec<&ClaudeSubagentEntry> = guard
            .entries
            .values()
            .filter(|e| e.thread_id == thread_id)
            .collect();
        items.sort_by_key(|e| {
            retention_sort_key(
                e.snapshot.status,
                e.snapshot.started_at_ms,
                e.completed_at_ms,
                e.order_seq,
            )
        });
        items
            .into_iter()
            .take(MAX_SUBAGENTS_PER_THREAD)
            .map(|e| e.snapshot.clone())
            .collect()
    }

    fn list_all_subagents(&self) -> HashMap<String, Vec<SubagentSnapshot>> {
        let guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
        let mut by_thread: HashMap<String, Vec<&ClaudeSubagentEntry>> = HashMap::new();
        for entry in guard.entries.values() {
            by_thread
                .entry(entry.thread_id.clone())
                .or_default()
                .push(entry);
        }
        by_thread
            .into_iter()
            .map(|(tid, mut items)| {
                items.sort_by_key(|e| {
                    retention_sort_key(
                        e.snapshot.status,
                        e.snapshot.started_at_ms,
                        e.completed_at_ms,
                        e.order_seq,
                    )
                });
                let snaps = items
                    .into_iter()
                    .take(MAX_SUBAGENTS_PER_THREAD)
                    .map(|e| e.snapshot.clone())
                    .collect();
                (tid, snaps)
            })
            .collect()
    }

    fn set_stale_quiet_threshold(&self, threshold: Duration) {
        *self
            .shared
            .stale_quiet_threshold
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = threshold;
    }

    fn reconcile_parent_idle(&self, thread_id: &str, force_cancel: bool) -> Vec<SubagentSnapshot> {
        let threshold = if force_cancel {
            Duration::ZERO
        } else {
            *self
                .shared
                .stale_quiet_threshold
                .lock()
                .unwrap_or_else(|p| p.into_inner())
        };
        let candidates: Vec<(String, Option<PathBuf>, u64, SystemTime)> = {
            let guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
            if guard.shut_down {
                return Vec::new();
            }
            guard
                .entries
                .iter()
                .filter(|(_, e)| {
                    e.thread_id == thread_id && e.snapshot.status == SubagentStatus::Running
                })
                .map(|(k, e)| {
                    (
                        k.clone(),
                        e.linked_path.clone(),
                        e.generation,
                        e.last_activity_at,
                    )
                })
                .collect()
        };
        if candidates.is_empty() {
            return Vec::new();
        }

        let now = SystemTime::now();
        let stale_keys = if force_cancel {
            candidates
                .into_iter()
                .map(|(key, _, gen_id, _)| (key, gen_id))
                .collect()
        } else {
            let check_candidates = || {
                let mut stale = Vec::new();
                for (key, linked_path_opt, gen_id, last_activity_at) in candidates {
                    let elapsed_mem = now.duration_since(last_activity_at).unwrap_or(Duration::ZERO);
                    let last_update = if elapsed_mem >= threshold {
                        if let Some(path) = linked_path_opt.as_deref() {
                            fs::metadata(path)
                                .and_then(|m| m.modified())
                                .unwrap_or(last_activity_at)
                        } else {
                            last_activity_at
                        }
                    } else {
                        last_activity_at
                    };
                    let elapsed = now.duration_since(last_update).unwrap_or(Duration::ZERO);
                    if elapsed >= threshold {
                        stale.push((key, gen_id));
                    }
                }
                stale
            };
            if tokio::runtime::Handle::try_current()
                .is_ok_and(|h| h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread)
            {
                tokio::task::block_in_place(check_candidates)
            } else {
                check_candidates()
            }
        };
        if stale_keys.is_empty() {
            return Vec::new();
        }

        let activity = if force_cancel {
            "cancelled".to_string()
        } else {
            "stale · parent idle".to_string()
        };
        let mut guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
        if guard.shut_down {
            return Vec::new();
        }
        let mut updated = Vec::new();
        for (key, expected_gen) in stale_keys {
            let next_seq = guard.next_gen;
            if let Some(entry) = guard.entries.get_mut(&key).filter(|e| {
                e.generation == expected_gen
                    && e.snapshot.status == SubagentStatus::Running
                    && now
                        .duration_since(e.last_activity_at)
                        .unwrap_or(Duration::ZERO)
                        >= threshold
            }) {
                entry.snapshot.status = SubagentStatus::Failed;
                entry.snapshot.activity = Some(activity.clone());
                entry.completed_at_ms = Some(now_epoch_ms());
                entry.order_seq = next_seq;
                entry.last_activity_at = now;
                entry.final_polled = false;
                updated.push(entry.snapshot.clone());
                guard.next_gen = next_seq + 1;
            }
        }
        updated
    }

    async fn subagent_transcript(
        &self,
        thread_id: &str,
        subagent_id: &str,
    ) -> Option<SubagentTranscriptSnapshot> {
        let key = subagent_key(thread_id, subagent_id);
        let should_poll = {
            let guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
            guard.entries.get(&key).is_some_and(|e| {
                guard.thread_to_session.contains_key(thread_id)
                    && (!e.has_rich_log
                        || (e.snapshot.status != SubagentStatus::Running && !e.final_polled))
            })
        };
        if should_poll {
            let shared = Arc::clone(&self.shared);
            let _ = tokio::task::spawn_blocking(move || {
                shared.poll_once_blocking();
            })
            .await;
        }
        let guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
        let entry = guard.entries.get(&key)?;
        if !entry.has_rich_log {
            return None;
        }
        Some(SubagentTranscriptSnapshot {
            thread_id: thread_id.to_string(),
            subagent_id: entry.snapshot.id.clone(),
            role: entry.snapshot.role.clone(),
            agent_type: entry.snapshot.agent_type.clone(),
            model: entry.snapshot.model.clone(),
            status: entry.snapshot.status,
            started_at_ms: entry.snapshot.started_at_ms,
            completed_at_ms: None,
            activity: entry.snapshot.activity.clone(),
            has_rich_log: true,
            seq: entry.transcript_seq,
            entries: entry.entries.clone(),
            truncated: entry.truncated,
        })
    }

    fn shutdown(&self) {
        {
            let mut guard = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
            guard.shut_down = true;
            guard.polling_active = false;
            guard.entries.clear();
            guard.agent_to_subagent.clear();
            guard.file_cursors.clear();
            guard.thread_to_session.clear();
            guard.session_to_thread.clear();
            guard.thread_to_cwd.clear();
        }
        self.shared.shutdown_notify.notify_waiters();
        if let Ok(mut handle_guard) = self.shared.poll_handle.lock() {
            if let Some(handle) = handle_guard.take() {
                handle.abort();
            }
        }
    }
}
