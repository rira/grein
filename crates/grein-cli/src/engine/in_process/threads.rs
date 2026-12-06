use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use grein_core::blackboard::DecisionLandmark;
use grein_core::error::CoreError;
use grein_core::model::{AuthorRole, ConversationNode, NodeId, Thread, ThreadId, ThreadKind};
use grein_core::port::dto::{EngineStreamEvent, HydratedThread, HydratedTurn, ThreadMeta};
use grein_workspace::git_status::RepoGitStatus;
use tokio::sync::oneshot;

use super::super::types::{
    is_internal_root_node, node_to_transcript_entry, normalize_custom_name, path_from_node_map,
    parse_typed_id, storage_err, thread_to_summary, truncate_chars_with_ellipsis, EngineError,
    ThreadSummary, TranscriptEntry,
};
use super::{EngineRuntime, InProcessEngine, SessionListenerCmd};

impl EngineRuntime {
    pub(super) fn load_thread_turns(
        &self,
        thread: &Thread,
    ) -> Result<Vec<TranscriptEntry>, EngineError> {
        let path = self
            .storage
            .get_trunk_path(&thread.active_leaf_id)
            .map_err(storage_err)?;
        let threads = self.storage.list_threads().map_err(storage_err)?;
        let is_root_agent = self.is_direct_root_agent(&threads, thread);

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

    pub(super) fn compute_thread_metadata(&self) -> Result<Vec<ThreadMeta>, EngineError> {
        let threads = self.storage.list_threads().map_err(storage_err)?;
        if threads.is_empty() {
            return Ok(Vec::new());
        }
        let known_ids: HashSet<ThreadId> = threads.iter().map(|t| t.id).collect();
        let nodes = self.storage.list_nodes().map_err(storage_err)?;
        let nodes_by_id: HashMap<NodeId, ConversationNode> =
            nodes.into_iter().map(|n| (n.id, n)).collect();

        let mut node_owner: HashMap<NodeId, ThreadId> = HashMap::new();

        for (idx, thread) in threads.iter().enumerate() {
            let path = path_from_node_map(thread.active_leaf_id, &nodes_by_id);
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
            let trunk = path_from_node_map(thread.parent_node_id, &nodes_by_id);
            let is_offline_root_main = self.is_direct_root_agent(&threads, thread)
                && trunk.len() == 1
                && trunk[0].id == thread.parent_node_id
                && !is_internal_root_node(trunk[0]);

            let parent_thread_id = if let Some(explicit_pid) = thread
                .parent_thread_id
                .filter(|pid| *pid != thread.id && known_ids.contains(pid))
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
                trunk
                    .iter()
                    .filter(|n| !is_internal_root_node(n))
                    .count()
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
                        .or_insert_with_key(|path| self.git_inspector.inspect_git_status(path))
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
                turns,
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
}

impl InProcessEngine {
    pub(super) async fn ensure_main_thread_impl(&self) -> Result<ThreadSummary, EngineError> {
        self.ensure_main_thread_profile_impl().await
    }

    pub(super) async fn fork_thread_with_title_impl(
        &self,
        source_thread_or_node: Option<&str>,
        title: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        self.fork_thread_with_provider_impl(source_thread_or_node, title, None)
            .await
    }

    pub(super) async fn fork_thread_with_provider_impl(
        &self,
        source_thread_or_node: Option<&str>,
        title: Option<&str>,
        agent_provider: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        let existing_threads = self.runtime.storage.list_threads().map_err(storage_err)?;
        let (parent_node_id, parent_thread_id, parent_cwd, parent_provider, source_thread) =
            match source_thread_or_node.map(str::trim).filter(|s| !s.is_empty()) {
                Some(raw) => {
                    if let Some(tid) = parse_typed_id::<ThreadId>(raw) {
                        if let Some(thread) =
                            self.runtime.storage.get_thread(&tid).map_err(storage_err)?
                        {
                            if thread.kind != ThreadKind::Agent {
                                return Err(EngineError::InvalidParams(format!(
                                    "cannot fork an agent branch from a {} thread",
                                    thread.kind
                                )));
                            }
                            (
                                thread.active_leaf_id,
                                Some(thread.id),
                                thread.cwd.clone(),
                                thread.agent_provider.clone(),
                                Some(thread),
                            )
                        } else if let Some(node) = self
                            .runtime
                            .storage
                            .get_node(&NodeId(tid.0))
                            .map_err(storage_err)?
                        {
                            (node.id, None, None, None, None)
                        } else {
                            return Err(EngineError::NotFound(format!("thread or node {raw}")));
                        }
                    } else {
                        return Err(EngineError::NotFound(format!("thread or node {raw}")));
                    }
                }
                None => {
                    if let Some(first) = existing_threads
                        .iter()
                        .find(|t| t.kind == ThreadKind::Agent)
                        .or_else(|| existing_threads.iter().find(|t| t.kind != ThreadKind::Group))
                    {
                        if first.kind != ThreadKind::Agent {
                            return Err(EngineError::InvalidParams(format!(
                                "cannot fork an agent branch from a {} thread",
                                first.kind
                            )));
                        }
                        (
                            first.active_leaf_id,
                            Some(first.id),
                            first.cwd.clone(),
                            first.agent_provider.clone(),
                            Some(first.clone()),
                        )
                    } else if let Some(last_node) = self.runtime.lock()?.last_node {
                        (last_node, None, None, None, None)
                    } else {
                        return Err(EngineError::NotFound("no turns recorded".to_string()));
                    }
                }
            };

        let resolved_provider = match agent_provider.map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => Some(self.runtime.require_available_provider(raw)?.id.clone()),
            None => parent_provider,
        };

        let explicit_custom = normalize_custom_name(title);
        let non_group_count = existing_threads
            .iter()
            .filter(|t| t.kind != ThreadKind::Group)
            .count();
        let default_title = if non_group_count == 0 {
            "Branch".to_string()
        } else {
            format!("Branch {}", non_group_count + 1)
        };
        let workspace_root = self
            .runtime
            .resolve_fork_workspace_root(source_thread.as_ref(), parent_cwd.as_deref());
        let profile_id = source_thread
            .as_ref()
            .map(|t| self.runtime.resolve_thread_profile_id(t))
            .unwrap_or_else(|| self.runtime.default_profile_name());

        let created = self.runtime.insert_new_thread_with_anchor_and_profile(
            parent_node_id,
            default_title,
            explicit_custom,
            parent_thread_id,
            ThreadKind::Agent,
            parent_cwd,
            resolved_provider,
            workspace_root,
            Some(profile_id),
        )?;

        let turns: Vec<HydratedTurn> = self
            .runtime
            .load_thread_turns(&created)?
            .into_iter()
            .map(|e| HydratedTurn {
                id: e.node_id,
                role: e.role,
                content: e.content,
            })
            .collect();

        self.runtime
            .emit_thread_created_with_turns(&created, false, turns)
            .await
    }

    pub(super) async fn create_root_thread_in_cwd_impl(
        &self,
        title: Option<&str>,
        cwd: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        self.create_root_with_profile_impl(title, cwd, None).await
    }

    pub(super) async fn create_agent_thread_impl(
        &self,
        title: Option<&str>,
        cwd: Option<&str>,
        parent_thread_id: Option<&str>,
        agent_provider: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        let Some(parent_raw) = parent_thread_id.map(str::trim).filter(|s| !s.is_empty()) else {
            return self
                .create_root_with_profile_and_provider_impl(title, cwd, None, agent_provider)
                .await;
        };
        let pid: ThreadId = parse_typed_id(parent_raw)
            .ok_or_else(|| EngineError::NotFound(format!("parent thread {parent_raw}")))?;
        let parent_thread = self
            .runtime
            .storage
            .get_thread(&pid)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("parent thread {parent_raw}")))?;
        if parent_thread.kind == ThreadKind::Terminal {
            return Err(EngineError::InvalidParams(
                "cannot create an agent thread under a terminal thread".to_string(),
            ));
        }

        let parent_profile_id = self.runtime.resolve_thread_profile_id(&parent_thread);
        let profile_cfg = self
            .runtime
            .resolve_profile_config_or_default(&parent_profile_id);
        let resolved_provider = self
            .runtime
            .resolve_default_provider_for_profile(&profile_cfg, agent_provider)?;

        let cwd_was_explicit = cwd.map(str::trim).is_some_and(|s| !s.is_empty());
        let resolved_cwd = match cwd.map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => {
                let path = PathBuf::from(raw);
                if !path.is_dir() {
                    return Err(EngineError::InvalidParams(format!(
                        "root cwd does not exist or is not a directory: {}",
                        path.display()
                    )));
                }
                let canonical = std::fs::canonicalize(&path).map_err(|e| {
                    EngineError::InvalidParams(format!(
                        "failed to resolve root cwd {}: {e}",
                        path.display()
                    ))
                })?;
                let dir_str = canonical.to_str().map(ToOwned::to_owned).ok_or_else(|| {
                    EngineError::InvalidParams("root cwd is not valid UTF-8".to_string())
                })?;
                Some(dir_str)
            }
            None => parent_thread
                .cwd
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| {
                    parent_thread
                        .workspace_root
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                }),
        };
        let workspace_root = self.runtime.resolve_agent_thread_workspace_root(
            resolved_cwd.as_deref(),
            cwd_was_explicit,
            Some(&parent_thread),
        );

        let existing_threads = self.runtime.storage.list_threads().map_err(storage_err)?;
        let explicit_custom = normalize_custom_name(title);
        let meta_before = self.runtime.compute_thread_metadata_async().await?;
        let mut n = meta_before
            .iter()
            .filter(|m| m.parent_thread_id.is_some())
            .count()
            + 1;
        while existing_threads
            .iter()
            .any(|t| t.title == format!("Agent {n}"))
        {
            n += 1;
        }
        let default_title = format!("Agent {n}");

        let root_node = ConversationNode::new_root(AuthorRole::System, "");
        self.runtime
            .storage
            .insert_node(&root_node)
            .map_err(storage_err)?;

        let created = self.runtime.insert_new_thread_with_anchor_and_profile(
            root_node.id,
            default_title,
            explicit_custom,
            Some(parent_thread.id),
            ThreadKind::Agent,
            resolved_cwd,
            resolved_provider,
            workspace_root,
            Some(parent_profile_id),
        )?;
        {
            let mut state = self.runtime.lock()?;
            state.last_node = Some(root_node.id);
        }

        self.runtime
            .emit_thread_created_with_turns(&created, false, Vec::new())
            .await
    }

    pub(super) async fn create_group_impl(
        &self,
        title: Option<&str>,
        parent_thread_id: Option<&str>,
        cwd: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        let parent_id = match parent_thread_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => {
                let pid: ThreadId = parse_typed_id(raw)
                    .ok_or_else(|| EngineError::NotFound(format!("parent thread {raw}")))?;
                let thread = self
                    .runtime
                    .storage
                    .get_thread(&pid)
                    .map_err(storage_err)?
                    .ok_or_else(|| EngineError::NotFound(format!("parent thread {raw}")))?;
                if thread.kind == ThreadKind::Terminal {
                    return Err(EngineError::InvalidParams(
                        "cannot create a group under a terminal thread".to_string(),
                    ));
                }
                Some(thread.id)
            }
            None => None,
        };
        let existing_threads = self.runtime.storage.list_threads().map_err(storage_err)?;
        let explicit_custom = normalize_custom_name(title);
        let mut n = existing_threads
            .iter()
            .filter(|t| t.kind == ThreadKind::Group)
            .count()
            + 1;
        while existing_threads
            .iter()
            .any(|t| t.title == format!("Group {n}"))
        {
            n += 1;
        }
        let root_node = ConversationNode::new_root(AuthorRole::System, "");
        self.runtime
            .storage
            .insert_node(&root_node)
            .map_err(storage_err)?;
        let resolved_cwd = match cwd.map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => {
                let path = PathBuf::from(raw);
                if !path.is_dir() {
                    return Err(EngineError::InvalidParams(format!(
                        "group cwd does not exist or is not a directory: {}",
                        path.display()
                    )));
                }
                let canonical = std::fs::canonicalize(&path).map_err(|e| {
                    EngineError::InvalidParams(format!(
                        "failed to resolve group cwd {}: {e}",
                        path.display()
                    ))
                })?;
                Some(
                    canonical
                        .to_str()
                        .map(ToOwned::to_owned)
                        .ok_or_else(|| {
                            EngineError::InvalidParams("group cwd is not valid UTF-8".to_string())
                        })?,
                )
            }
            None => None,
        };
        let workspace_root = self
            .runtime
            .resolve_group_workspace_root(parent_id, resolved_cwd.as_deref());
        let profile_id = match parent_id {
            Some(pid) => self
                .runtime
                .storage
                .get_thread(&pid)
                .map_err(storage_err)?
                .map(|t| self.runtime.resolve_thread_profile_id(&t))
                .unwrap_or_else(|| self.runtime.default_profile_name()),
            None => self.runtime.default_profile_name(),
        };
        let created = self.runtime.insert_new_thread_with_anchor_and_profile(
            root_node.id,
            format!("Group {n}"),
            explicit_custom,
            parent_id,
            ThreadKind::Group,
            None,
            None,
            workspace_root,
            Some(profile_id),
        )?;
        self.runtime
            .emit_thread_created_with_turns(&created, false, Vec::new())
            .await
    }

    pub(super) async fn list_recent_user_prompts_impl(
        &self,
        limit: usize,
    ) -> Result<Vec<String>, EngineError> {
        self.runtime
            .storage
            .list_recent_user_prompts(limit)
            .map_err(storage_err)
    }

    pub(super) async fn list_workspace_files_impl(
        &self,
        root: Option<&str>,
    ) -> Result<Vec<String>, EngineError> {
        let fallback = self.runtime.cwd.clone();
        let explicit = root
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let inspector = Arc::clone(&self.runtime.git_inspector);
        tokio::task::spawn_blocking(move || {
            let target_root = explicit.filter(|p| p.is_dir()).unwrap_or(fallback);
            inspector.list_workspace_files(&target_root, 5_000)
        })
        .await
        .map_err(|e| EngineError::Transport(format!("list_workspace_files task panicked: {e}")))
    }

    pub(super) async fn rename_thread_impl(
        &self,
        thread_id: &str,
        title: &str,
    ) -> Result<ThreadSummary, EngineError> {
        let trimmed = title.trim();
        let custom_name = (!trimmed.is_empty()).then_some(trimmed);

        let tid: ThreadId = parse_typed_id(thread_id)
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
        self.runtime
            .storage
            .update_thread_custom_name(&tid, custom_name)
            .map_err(|e| match e {
                CoreError::ThreadNotFound(_) => EngineError::NotFound(format!("thread {thread_id}")),
                other => storage_err(other),
            })?;

        let updated = self
            .runtime
            .storage
            .get_thread(&tid)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
        let threads = self.runtime.storage.list_threads().map_err(storage_err)?;
        let is_first = threads.first().is_some_and(|t| t.id == updated.id);
        let summary = thread_to_summary(&updated, is_first);

        self.runtime
            .emit_tui(EngineStreamEvent::ThreadCustomNameUpdated {
                thread_id: summary.thread_id.clone(),
                custom_name: summary.custom_name.clone(),
            });
        Ok(summary)
    }

    pub(super) async fn list_threads_impl(&self) -> Result<Vec<ThreadSummary>, EngineError> {
        let threads = self.runtime.storage.list_threads().map_err(storage_err)?;
        Ok(threads
            .iter()
            .enumerate()
            .map(|(i, t)| thread_to_summary(t, i == 0))
            .collect())
    }

    pub(super) async fn get_transcript_impl(&self) -> Result<Vec<TranscriptEntry>, EngineError> {
        let threads = self.runtime.storage.list_threads().map_err(storage_err)?;
        if let Some(first) = threads
            .iter()
            .find(|t| t.kind == ThreadKind::Agent)
            .or_else(|| threads.iter().find(|t| t.kind != ThreadKind::Group))
            .or_else(|| threads.first())
        {
            return self.runtime.load_thread_turns(first);
        }
        let nodes = self.runtime.storage.list_nodes().map_err(storage_err)?;
        Ok(nodes
            .into_iter()
            .filter(|n| !is_internal_root_node(n))
            .map(|n| node_to_transcript_entry(&n))
            .collect())
    }

    pub(super) async fn get_thread_transcript_impl(
        &self,
        thread_id: &str,
    ) -> Result<Vec<TranscriptEntry>, EngineError> {
        let tid: ThreadId = parse_typed_id(thread_id)
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
        let thread = self
            .runtime
            .storage
            .get_thread(&tid)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
        self.runtime.load_thread_turns(&thread)
    }

    pub(super) async fn merge_thread_with_summary_impl(
        &self,
        source_id: &str,
        target_id: Option<&str>,
        summary: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        let source_tid: ThreadId = parse_typed_id(source_id)
            .ok_or_else(|| EngineError::NotFound(format!("thread {source_id}")))?;
        let source = self
            .runtime
            .storage
            .get_thread(&source_tid)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("thread {source_id}")))?;
        if source.kind != ThreadKind::Agent {
            return Err(EngineError::InvalidParams(format!(
                "cannot merge a {} thread into an agent context",
                source.kind
            )));
        }

        let explicit_target = match target_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => match parse_typed_id::<ThreadId>(raw) {
                Some(tid) if tid != source_tid => {
                    self.runtime.storage.get_thread(&tid).map_err(storage_err)?
                }
                _ => None,
            },
            None => None,
        };

        let target_thread = match explicit_target {
            Some(t) => Some(t),
            None => {
                let meta = self.runtime.compute_thread_metadata_async().await?;
                let parent_tid = meta
                    .into_iter()
                    .find(|m| m.thread_id == source.id.0.to_string())
                    .and_then(|m| m.parent_thread_id)
                    .and_then(|pid| parse_typed_id::<ThreadId>(&pid))
                    .filter(|tid| *tid != source_tid);
                match parent_tid {
                    Some(pid) => self.runtime.storage.get_thread(&pid).map_err(storage_err)?,
                    None => None,
                }
            }
        };

        let Some(target) = target_thread.filter(|t| t.id != source_tid) else {
            return Err(EngineError::InvalidParams(
                "cannot join a root context without a parent branch".to_string(),
            ));
        };
        if target.kind != ThreadKind::Agent {
            return Err(EngineError::InvalidParams(format!(
                "cannot merge into a {} thread",
                target.kind
            )));
        }

        let source_threads = self.runtime.storage.list_threads().map_err(storage_err)?;
        let source_is_first = source_threads.first().is_some_and(|t| t.id == source.id);
        let source_summary = thread_to_summary(&source, source_is_first);
        let source_title = source_summary
            .custom_name
            .clone()
            .unwrap_or_else(|| source_summary.title.clone());
        let resolved_summary = match summary.map(str::trim).filter(|s| !s.is_empty()) {
            Some(explicit) => truncate_chars_with_ellipsis(explicit, 400),
            None => {
                let turns = self.runtime.load_thread_turns(&source)?;
                let raw_digest = turns
                    .iter()
                    .rev()
                    .find(|t| t.role == "assistant" && !t.content.trim().is_empty())
                    .or_else(|| {
                        turns
                            .iter()
                            .rev()
                            .find(|t| t.role == "user" && !t.content.trim().is_empty())
                    })
                    .or_else(|| turns.iter().rev().find(|t| !t.content.trim().is_empty()))
                    .map(|t| t.content.as_str())
                    .unwrap_or(source_title.as_str());
                let normalized = raw_digest.split_whitespace().collect::<Vec<_>>().join(" ");
                truncate_chars_with_ellipsis(&normalized, 400)
            }
        };

        let target_id_str = target.id.0.to_string();
        let _target_turn_guard = self
            .runtime
            .acquire_thread_turn_lock(&target_id_str)
            .await?;
        let target_cmd_tx = {
            let state = self.runtime.lock()?;
            state
                .active_acp_sessions
                .get(&target_id_str)
                .map(|s| s.cmd_tx.clone())
        };
        if let Some(cmd_tx) = target_cmd_tx {
            let (reply_tx, reply_rx) = oneshot::channel();
            if cmd_tx
                .send(SessionListenerCmd::PrepareSolicited { reply_tx })
                .is_ok()
            {
                let _ = reply_rx.await;
            }
        }
        let source_path = source
            .cwd
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .or_else(|| {
                source
                    .workspace_root
                    .as_deref()
                    .map(str::trim)
                    .filter(|c| !c.is_empty())
            })
            .map(PathBuf::from)
            .unwrap_or_else(|| self.runtime.cwd.clone());
        let git_inspector = Arc::clone(&self.runtime.git_inspector);
        let source_git_status =
            tokio::task::spawn_blocking(move || git_inspector.inspect_git_status(&source_path))
                .await
                .ok()
                .flatten();
        let git_branch = source_git_status.as_ref().and_then(|s| s.branch.clone());
        let diff_stats = source_git_status
            .as_ref()
            .filter(|s| s.dirty_count > 0 && (s.added_lines > 0 || s.deleted_lines > 0))
            .map(|s| (s.added_lines, s.deleted_lines));

        let fresh_target = self
            .runtime
            .storage
            .get_thread(&target.id)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("thread {target_id_str}")))?;
        let landmark = DecisionLandmark::new(source_tid, &source_title, &resolved_summary);
        let landmark_node =
            landmark.to_conversation_node_with_diff_stats(Some(fresh_target.active_leaf_id), diff_stats);
        self.runtime
            .storage
            .insert_node(&landmark_node)
            .map_err(storage_err)?;
        self.runtime
            .storage
            .update_thread_leaf(&fresh_target.id, &landmark_node.id)
            .map_err(storage_err)?;
        {
            let mut state = self.runtime.lock()?;
            state.last_node = Some(landmark_node.id);
            if let Some(entry) = state.active_acp_sessions.get_mut(&target_id_str) {
                entry.pending_landmarks.push(landmark_node.content.clone());
            }
        }

        self.runtime
            .storage
            .mark_thread_merged(&source_tid, true)
            .map_err(storage_err)?;
        let updated = self
            .runtime
            .storage
            .get_thread(&source_tid)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("thread {source_id}")))?;

        self.runtime.emit_tui(EngineStreamEvent::ThreadMerged {
            thread_id: updated.id.0.to_string(),
            target_thread_id: target_id_str,
            summary: resolved_summary,
            source_title: Some(source_title),
            git_branch,
            diff_stats,
        });
        let meta = self.runtime.compute_thread_metadata_async().await?;
        self.runtime
            .emit_tui(EngineStreamEvent::ThreadMetadataUpdated { meta });

        Ok(thread_to_summary(&updated, source_is_first))
    }

    pub(super) async fn delete_thread_impl(&self, thread_id: &str) -> Result<String, EngineError> {
        self.delete_thread_profile_aware_impl(thread_id).await
    }
}
