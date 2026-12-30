use std::path::PathBuf;
use std::sync::Arc;

use grein_core::error::CoreError;
use grein_core::model::{AuthorRole, ConversationNode, NodeId, Thread, ThreadId, ThreadKind};
use grein_core::port::dto::{EngineStreamEvent, HydratedTurn, ServerInfo};
use grein_core::remote_group::RemoteGroupTarget;

use super::super::types::{
    is_internal_root_node, node_to_transcript_entry, normalize_custom_name, parse_typed_id,
    storage_err, thread_to_summary, EngineError, ThreadSummary, TranscriptEntry,
};
use super::profile_helpers::NewThreadSpec;
use super::profile_service::ProfileService;
use super::EngineRuntime;

#[derive(Clone)]
pub(super) struct ThreadService {
    pub(super) runtime: Arc<EngineRuntime>,
    profile_service: ProfileService,
}

impl ThreadService {
    pub(super) fn new(runtime: Arc<EngineRuntime>, profile_service: ProfileService) -> Self {
        Self {
            runtime,
            profile_service,
        }
    }

    pub(super) async fn ensure_main_thread(&self) -> Result<ThreadSummary, EngineError> {
        self.profile_service.ensure_main_thread_profile().await
    }

    pub(super) async fn fork_thread_with_title(
        &self,
        source_thread_or_node: Option<&str>,
        title: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        self.fork_thread_with_provider(source_thread_or_node, title, None)
            .await
    }

    pub(super) async fn fork_thread_with_provider(
        &self,
        source_thread_or_node: Option<&str>,
        title: Option<&str>,
        agent_provider: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        let existing_threads = self.runtime.storage.list_threads().map_err(storage_err)?;
        let (parent_node_id, parent_thread_id, parent_cwd, parent_provider, source_thread) =
            match source_thread_or_node
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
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
                        .or_else(|| {
                            existing_threads
                                .iter()
                                .find(|t| t.kind != ThreadKind::Group)
                        })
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
            Some(raw) => Some(
                self.runtime
                    .driver_registry
                    .require_available_provider(raw)?
                    .id
                    .clone(),
            ),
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

    pub(super) async fn create_root_thread_in_cwd(
        &self,
        title: Option<&str>,
        cwd: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        self.profile_service
            .create_root_with_profile(title, cwd, None)
            .await
    }

    pub(super) async fn create_agent_thread(
        &self,
        title: Option<&str>,
        cwd: Option<&str>,
        parent_thread_id: Option<&str>,
        agent_provider: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        let Some(parent_raw) = parent_thread_id.map(str::trim).filter(|s| !s.is_empty()) else {
            return self
                .profile_service
                .create_root_with_profile_and_provider(title, cwd, None, agent_provider)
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
                let canonical = tokio::fs::canonicalize(&path).await.map_err(|e| {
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
        let known_ids: std::collections::HashSet<ThreadId> =
            existing_threads.iter().map(|t| t.id).collect();
        let existing_titles: std::collections::HashSet<&str> =
            existing_threads.iter().map(|t| t.title.as_str()).collect();
        let mut n = existing_threads
            .iter()
            .filter(|t| {
                t.parent_thread_id
                    .is_some_and(|pid| pid != t.id && known_ids.contains(&pid))
            })
            .count()
            + 1;
        while existing_titles.contains(format!("Agent {n}").as_str()) {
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

    pub(super) async fn create_group(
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
                let canonical = tokio::fs::canonicalize(&path).await.map_err(|e| {
                    EngineError::InvalidParams(format!(
                        "failed to resolve group cwd {}: {e}",
                        path.display()
                    ))
                })?;
                Some(canonical.to_str().map(ToOwned::to_owned).ok_or_else(|| {
                    EngineError::InvalidParams("group cwd is not valid UTF-8".to_string())
                })?)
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

    fn resolve_remote_group_parent(
        &self,
        parent_thread_id: Option<ThreadId>,
    ) -> Result<(Option<ThreadId>, String), EngineError> {
        let Some(pid) = parent_thread_id else {
            return Ok((None, self.runtime.default_profile_name()));
        };
        let parent = self
            .runtime
            .storage
            .get_thread(&pid)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("parent thread {pid}")))?;
        if parent.kind != ThreadKind::Group {
            return Err(EngineError::InvalidParams(format!(
                "cannot create a remote group under a {} thread",
                parent.kind
            )));
        }
        let profile_id = self.runtime.resolve_thread_profile_id(&parent);
        Ok((Some(parent.id), profile_id))
    }

    fn next_group_default_title(existing_threads: &[Thread]) -> String {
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
        format!("Group {n}")
    }

    pub(super) async fn create_remote_group(
        &self,
        title: String,
        parent_thread_id: Option<ThreadId>,
        target: RemoteGroupTarget,
    ) -> Result<Thread, EngineError> {
        target
            .validate()
            .map_err(|e| EngineError::InvalidParams(e.to_string()))?;
        let (parent_id, profile_id) = self.resolve_remote_group_parent(parent_thread_id)?;
        let existing_threads = self.runtime.storage.list_threads().map_err(storage_err)?;
        let default_title = Self::next_group_default_title(&existing_threads);
        let explicit_custom = normalize_custom_name(Some(&title));

        let root_node = ConversationNode::new_root(AuthorRole::System, "");
        self.runtime
            .storage
            .insert_node(&root_node)
            .map_err(storage_err)?;

        let created = self.runtime.insert_thread_with_anchor(NewThreadSpec {
            parent_node_id: root_node.id,
            default_title,
            custom_name: explicit_custom,
            parent_thread_id: parent_id,
            kind: ThreadKind::Group,
            cwd: None,
            agent_provider: None,
            workspace_root: None,
            profile_id: Some(profile_id),
            remote_target: Some(target),
        })?;
        self.runtime
            .emit_thread_created_with_turns(&created, false, Vec::new())
            .await?;
        Ok(created)
    }

    pub(super) async fn list_recent_user_prompts(
        &self,
        limit: usize,
    ) -> Result<Vec<String>, EngineError> {
        self.runtime
            .storage
            .list_recent_user_prompts(limit)
            .map_err(storage_err)
    }

    pub(super) async fn list_workspace_files(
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
            let target = explicit.filter(|p| p.is_dir()).unwrap_or(fallback);
            let target = std::fs::canonicalize(&target).unwrap_or(target);
            let scan_root = grein_workspace::git::GitRepository::discover(&target)
                .map(|repo| repo.root().to_path_buf())
                .unwrap_or(target);
            inspector.list_workspace_files(&scan_root, 5_000)
        })
        .await
        .map_err(|e| EngineError::Transport(format!("list_workspace_files task panicked: {e}")))
    }

    pub(super) async fn rename_thread(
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
                CoreError::ThreadNotFound(_) => {
                    EngineError::NotFound(format!("thread {thread_id}"))
                }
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

    pub(super) async fn list_threads(&self) -> Result<Vec<ThreadSummary>, EngineError> {
        let threads = self.runtime.storage.list_threads().map_err(storage_err)?;
        Ok(threads
            .iter()
            .enumerate()
            .map(|(i, t)| thread_to_summary(t, i == 0))
            .collect())
    }

    pub(super) async fn get_transcript(&self) -> Result<Vec<TranscriptEntry>, EngineError> {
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

    pub(super) async fn get_thread_transcript(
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

    pub(super) async fn get_thread_transcripts(
        &self,
        thread_ids: &[String],
    ) -> Result<std::collections::HashMap<String, Vec<TranscriptEntry>>, EngineError> {
        let threads = self.runtime.storage.list_threads().map_err(storage_err)?;
        let by_id: std::collections::HashMap<ThreadId, &_> =
            threads.iter().map(|t| (t.id, t)).collect();
        let mut out = std::collections::HashMap::with_capacity(thread_ids.len());
        for raw_id in thread_ids {
            let tid: ThreadId = parse_typed_id(raw_id)
                .ok_or_else(|| EngineError::NotFound(format!("thread {raw_id}")))?;
            let thread = by_id
                .get(&tid)
                .ok_or_else(|| EngineError::NotFound(format!("thread {raw_id}")))?;
            let turns = self
                .runtime
                .load_thread_turns_with_threads(thread, &threads)?;
            out.insert(raw_id.clone(), turns);
        }
        Ok(out)
    }

    pub(super) async fn delete_thread(&self, thread_id: &str) -> Result<String, EngineError> {
        self.delete_thread_profile_aware(thread_id).await
    }

    pub(super) async fn server_info(&self) -> Result<Option<ServerInfo>, EngineError> {
        Ok(Some(ServerInfo {
            version: env!("CARGO_PKG_VERSION").to_string(),
            protocol_version: 1,
            pid: std::process::id(),
            started_at: self.runtime.started_at.clone(),
        }))
    }
}
