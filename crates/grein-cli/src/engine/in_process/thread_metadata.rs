use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use grein_core::model::{NodeHeader, NodeId, Thread, ThreadId, ThreadKind};
use grein_core::port::dto::{EngineStreamEvent, HydratedThread, HydratedTurn, ThreadMeta};
use grein_workspace::git_status::RepoGitStatus;

use super::super::types::{
    is_internal_root_node, node_to_transcript_entry, normalize_custom_name, storage_err,
    thread_to_summary, EngineError, ThreadSummary, TranscriptEntry,
};
use super::EngineRuntime;

const GIT_STATUS_CACHE_TTL: Duration = Duration::from_millis(500);
const GIT_STATUS_CACHE_MAX_ENTRIES: usize = 256;

fn header_path_from_map(
    leaf_id: NodeId,
    nodes_by_id: &HashMap<NodeId, NodeHeader>,
) -> Vec<NodeHeader> {
    let mut path = Vec::new();
    let mut cur = Some(leaf_id);
    let mut visited = HashSet::new();
    while let Some(nid) = cur {
        if !visited.insert(nid) {
            break;
        }
        let Some(node) = nodes_by_id.get(&nid) else {
            break;
        };
        path.push(*node);
        cur = node.parent_id;
    }
    path.reverse();
    path
}

impl EngineRuntime {
    pub(super) fn load_thread_turns_with_threads(
        &self,
        thread: &Thread,
        threads: &[Thread],
    ) -> Result<Vec<TranscriptEntry>, EngineError> {
        let path = self
            .storage
            .get_trunk_path(&thread.active_leaf_id)
            .map_err(storage_err)?;
        let is_root_agent = self.is_direct_root_agent(threads, thread);

        let skip_count = match path.iter().position(|n| n.id == thread.parent_node_id) {
            Some(0) if is_root_agent && !is_internal_root_node(&path[0]) => 0,
            Some(idx) => idx + 1,
            None => 0,
        };

        Ok(path
            .into_iter()
            .skip(skip_count)
            .filter(|n| !is_internal_root_node(n))
            .map(|n| node_to_transcript_entry(&n))
            .collect())
    }

    pub(super) fn load_thread_turns(
        &self,
        thread: &Thread,
    ) -> Result<Vec<TranscriptEntry>, EngineError> {
        let threads = self.storage.list_threads().map_err(storage_err)?;
        self.load_thread_turns_with_threads(thread, &threads)
    }

    pub(super) fn compute_thread_metadata(&self) -> Result<Vec<ThreadMeta>, EngineError> {
        let threads = self.storage.list_threads().map_err(storage_err)?;
        if threads.is_empty() {
            return Ok(Vec::new());
        }
        let threads_by_id: HashMap<ThreadId, &Thread> =
            threads.iter().map(|t| (t.id, t)).collect();
        let first_agent_id = threads
            .iter()
            .find(|t| t.kind == ThreadKind::Agent)
            .map(|t| t.id);
        let headers = self.storage.list_node_headers().map_err(storage_err)?;
        let nodes_by_id: HashMap<NodeId, NodeHeader> =
            headers.into_iter().map(|n| (n.id, n)).collect();

        let mut node_owner: HashMap<NodeId, ThreadId> = HashMap::new();

        for (idx, thread) in threads.iter().enumerate() {
            let path = header_path_from_map(thread.active_leaf_id, &nodes_by_id);
            let parent_pos = path.iter().position(|n| n.id == thread.parent_node_id);

            if idx == 0 || path.first().is_some_and(|n| n.id == thread.parent_node_id) {
                for node in &path {
                    node_owner.entry(node.id).or_insert(thread.id);
                }
            } else if let Some(p_idx) = parent_pos {
                for node in path.iter().skip(p_idx + 1) {
                    node_owner.entry(node.id).or_insert(thread.id);
                }
            } else {
                for node in &path {
                    node_owner.entry(node.id).or_insert(thread.id);
                }
            }
        }

        let mut git_cache: HashMap<PathBuf, Option<RepoGitStatus>> = HashMap::new();
        let mut meta = Vec::with_capacity(threads.len());
        for (idx, thread) in threads.iter().enumerate() {
            let trunk = header_path_from_map(thread.parent_node_id, &nodes_by_id);
            let is_direct_root = thread.kind == ThreadKind::Agent
                && first_agent_id == Some(thread.id)
                && match thread.parent_thread_id {
                    None => true,
                    Some(pid) => threads_by_id.get(&pid).is_some_and(|p| {
                        p.kind == ThreadKind::Group && p.parent_thread_id.is_none()
                    }),
                };
            let is_offline_root_main = is_direct_root
                && trunk.len() == 1
                && trunk[0].id == thread.parent_node_id
                && !trunk[0].is_internal_root;

            let parent_thread_id = if let Some(explicit_pid) = thread
                .parent_thread_id
                .filter(|pid| *pid != thread.id && threads_by_id.contains_key(pid))
            {
                Some(explicit_pid.0.to_string())
            } else if idx == 0
                && trunk.len() <= 1
                && trunk.first().is_some_and(|n| n.id == thread.parent_node_id)
            {
                None
            } else {
                let mut found = None;
                let mut cur = Some(thread.parent_node_id);
                let mut visited = HashSet::new();
                while let Some(nid) = cur {
                    if !visited.insert(nid) {
                        break;
                    }
                    if let Some(owner) = node_owner.get(&nid) {
                        if *owner != thread.id {
                            found = Some(owner.0.to_string());
                            break;
                        }
                    }
                    cur = nodes_by_id.get(&nid).and_then(|n| n.parent_id);
                }
                found
            };

            let inherited_turn_count = if is_offline_root_main {
                0
            } else {
                trunk.iter().filter(|n| !n.is_internal_root).count()
            };

            let (git_branch, git_remote, git_dirty, git_added, git_deleted) =
                if thread.kind == ThreadKind::Group {
                    (None, None, 0, 0, 0)
                } else {
                    let target_path = thread
                        .cwd
                        .as_deref()
                        .map(str::trim)
                        .filter(|c| !c.is_empty())
                        .or_else(|| {
                            thread
                                .workspace_root
                                .as_deref()
                                .map(str::trim)
                                .filter(|c| !c.is_empty())
                        })
                        .map(PathBuf::from)
                        .unwrap_or_else(|| self.cwd.clone());
                    let git_remote = self.cached_git_remote(&target_path);
                    let git_status = git_cache
                        .entry(target_path)
                        .or_insert_with_key(|path| self.cached_git_status(path))
                        .as_ref();
                    (
                        git_status.and_then(|s| s.branch.clone()),
                        git_remote,
                        git_status.map_or(0, |s| s.dirty_count),
                        git_status.map_or(0, |s| s.added_lines),
                        git_status.map_or(0, |s| s.deleted_lines),
                    )
                };

            meta.push(ThreadMeta {
                thread_id: thread.id.0.to_string(),
                parent_thread_id,
                inherited_turn_count,
                merged: thread.merged,
                kind: thread.kind,
                cwd: thread.cwd.clone(),
                git_branch,
                git_remote,
                git_dirty,
                git_added,
                git_deleted,
                custom_name: normalize_custom_name(thread.custom_name.as_deref()),
                agent_provider: thread.agent_provider.clone(),
                workspace_root: thread.workspace_root.clone(),
                profile_id: thread.profile_id.clone(),
                profile_badge: None,
                profile_badge_tone: None,
                profile_prompt_on_enter: false,
            });
        }

        self.enrich_thread_metadata_profiles(&mut meta, &threads);
        Ok(meta)
    }

    pub(super) async fn compute_thread_metadata_async(
        self: &Arc<Self>,
    ) -> Result<Vec<ThreadMeta>, EngineError> {
        let rt = Arc::clone(self);
        tokio::task::spawn_blocking(move || rt.compute_thread_metadata())
            .await
            .map_err(|e| EngineError::Transport(format!("thread metadata task panicked: {e}")))?
    }

    pub(super) fn spawn_background_metadata_refresh(self: &Arc<Self>) {
        let rt = Arc::clone(self);
        tokio::spawn(async move {
            if let Ok(meta) = rt.compute_thread_metadata_async().await {
                rt.emit_tui(EngineStreamEvent::ThreadMetadataUpdated { meta });
            }
        });
    }

    pub(super) async fn emit_thread_created_with_turns(
        self: &Arc<Self>,
        created: &Thread,
        is_first: bool,
        turns: Vec<HydratedTurn>,
    ) -> Result<ThreadSummary, EngineError> {
        let summary = thread_to_summary(created, is_first);
        self.emit_tui(EngineStreamEvent::ThreadCreated {
            thread: HydratedThread {
                id: summary.thread_id.clone(),
                title: summary.title.clone(),
                custom_name: summary.custom_name.clone(),
                agent_provider: summary.agent_provider.clone(),
                status: summary.status,
                turns,
                ..HydratedThread::default()
            },
        });
        let meta = self.compute_thread_metadata_async().await?;
        self.emit_tui(EngineStreamEvent::ThreadMetadataUpdated { meta });
        Ok(summary)
    }

    fn cached_git_remote(&self, target_path: &PathBuf) -> Option<String> {
        if let Ok(cache) = self.repo_remote_cache.lock() {
            if let Some(cached) = cache.get(target_path) {
                return cached.clone();
            }
        }
        let computed = self.git_inspector.remote_org_repo(target_path);
        if let Ok(mut cache) = self.repo_remote_cache.lock() {
            cache.insert(target_path.clone(), computed.clone());
        }
        computed
    }

    fn cached_git_status(&self, target_path: &PathBuf) -> Option<RepoGitStatus> {
        let now = Instant::now();
        if let Ok(cache) = self.git_status_cache.lock() {
            if let Some((fetched_at, status)) = cache.get(target_path) {
                if now.saturating_duration_since(*fetched_at) < GIT_STATUS_CACHE_TTL {
                    return status.clone();
                }
            }
        }
        let computed = self.git_inspector.inspect_git_status(target_path);
        if let Ok(mut cache) = self.git_status_cache.lock() {
            if cache.len() >= GIT_STATUS_CACHE_MAX_ENTRIES {
                cache.retain(|_, (ts, _)| {
                    now.saturating_duration_since(*ts) < GIT_STATUS_CACHE_TTL
                });
                if cache.len() >= GIT_STATUS_CACHE_MAX_ENTRIES {
                    cache.clear();
                }
            }
            cache.insert(target_path.clone(), (now, computed.clone()));
        }
        computed
    }

    #[allow(dead_code)]
    pub(crate) fn invalidate_git_status_cache(&self) {
        if let Ok(mut cache) = self.git_status_cache.lock() {
            cache.clear();
        }
    }
}
