use std::path::Path;
use std::sync::Arc;

use grein_core::model::{AuthorRole, ConversationNode, NodeId, Thread, ThreadId, ThreadKind};
use grein_core::port::dto::{EngineStreamEvent, ProfileSummary};
use grein_core::profiles::{validate_profile_name, ProfileConfig, DEFAULT_PROFILE_NAME};

use super::super::types::{
    normalize_custom_name, parse_typed_id, storage_err, thread_to_summary, EngineError,
    ThreadSummary, INTERNAL_ROOT_CONTENT,
};
use super::profile_helpers::{normalized_opt, root_title_for_workspace};
use super::pty_service::PtyTerminalService;
use super::EngineRuntime;

#[derive(Clone)]
pub(super) struct ProfileService {
    runtime: Arc<EngineRuntime>,
}

impl ProfileService {
    pub(super) fn new(runtime: Arc<EngineRuntime>) -> Self {
        Self { runtime }
    }

    pub(super) async fn ensure_main_thread_profile(&self) -> Result<ThreadSummary, EngineError> {
        let (canonical_cwd, target_root, _, _) = self.runtime.resolve_canonical_dir_input(None)?;
        let default_profile = self.runtime.default_profile_name();
        let threads = self.runtime.storage.list_threads().map_err(storage_err)?;

        let matching_groups: Vec<&Thread> = threads
            .iter()
            .filter(|t| {
                t.parent_thread_id.is_none()
                    && t.kind == ThreadKind::Group
                    && self
                        .runtime
                        .thread_matches_workspace_target(t, &canonical_cwd, &target_root)
            })
            .collect();

        let preferred_group = matching_groups
            .iter()
            .copied()
            .find(|g| {
                normalized_opt(g.profile_id.as_deref())
                    .unwrap_or_else(|| DEFAULT_PROFILE_NAME.to_string())
                    == default_profile
            })
            .or_else(|| matching_groups.first().copied());

        if let Some(group) = preferred_group {
            if let Some(agent) = threads
                .iter()
                .find(|t| t.kind == ThreadKind::Agent && t.parent_thread_id == Some(group.id))
            {
                let is_first = threads.first().is_some_and(|t| t.id == agent.id);
                return Ok(thread_to_summary(agent, is_first));
            }
        }

        // Capture pre-existing offline nodes BEFORE creating a new ProfileRoot Group node.
        let nodes_before = self.runtime.storage.list_nodes().map_err(storage_err)?;
        let has_non_group = threads.iter().any(|t| t.kind != ThreadKind::Group);
        let preexisting_pair = if !has_non_group {
            if let (Some(first), Some(last)) = (nodes_before.first(), nodes_before.last()) {
                Some((first.id, last.id))
            } else {
                None
            }
        } else {
            None
        };

        let (group, _) = self.runtime.ensure_profile_root_group(
            &canonical_cwd,
            &target_root,
            &default_profile,
        )?;
        let profile_cfg = self
            .runtime
            .resolve_profile_config_or_default(&default_profile);
        let resolved_provider = self
            .runtime
            .resolve_default_provider_for_profile(&profile_cfg, None)?;

        let (root_id, leaf_id) = match preexisting_pair {
            Some(pair) => pair,
            None => {
                let root_node = ConversationNode::new(
                    NodeId::new(),
                    None::<NodeId>,
                    AuthorRole::System,
                    INTERNAL_ROOT_CONTENT.to_string(),
                );
                self.runtime
                    .storage
                    .insert_node(&root_node)
                    .map_err(storage_err)?;
                (root_node.id, root_node.id)
            }
        };

        let title = self.runtime.next_child_agent_title(&threads, true);
        let mut created = self.runtime.insert_new_thread_with_anchor_and_profile(
            root_id,
            title,
            None,
            Some(group.id),
            ThreadKind::Agent,
            None,
            resolved_provider,
            group.workspace_root.clone(),
            group.profile_id.clone(),
        )?;
        if leaf_id != root_id {
            self.runtime
                .storage
                .update_thread_leaf(&created.id, &leaf_id)
                .map_err(storage_err)?;
            created = self
                .runtime
                .storage
                .get_thread(&created.id)
                .map_err(storage_err)?
                .unwrap_or(created);
        }
        if let Ok(mut state) = self.runtime.lock() {
            state.last_node = Some(leaf_id);
        }
        Ok(thread_to_summary(&created, true))
    }

    pub(super) async fn create_root_with_profile(
        &self,
        title: Option<&str>,
        cwd: Option<&str>,
        profile_id: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        self.create_root_with_profile_and_provider(title, cwd, profile_id, None)
            .await
    }

    fn rollback_created_root_group(&self, root_group: &Thread) {
        let _ = self.runtime.storage.delete_thread(&root_group.id);
        let next_active_thread_id = self
            .runtime
            .storage
            .list_threads()
            .ok()
            .and_then(|remaining| {
                remaining
                    .iter()
                    .find(|t| t.kind != ThreadKind::Group)
                    .or_else(|| remaining.first())
                    .map(|t| t.id.0.to_string())
            })
            .unwrap_or_default();
        self.runtime.emit_tui(EngineStreamEvent::ThreadDeleted {
            thread_id: root_group.id.0.to_string(),
            next_active_thread_id,
        });
    }

    pub(super) async fn create_root_with_profile_and_provider(
        &self,
        title: Option<&str>,
        cwd: Option<&str>,
        profile_id: Option<&str>,
        agent_provider: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        let profile_cfg = self.runtime.resolve_profile_config(profile_id)?;
        let resolved_provider = self
            .runtime
            .resolve_default_provider_for_profile(&profile_cfg, agent_provider)?;
        let cwd_was_explicit = cwd.map(str::trim).is_some_and(|s| !s.is_empty());
        let (_, _, canonical_cwd_str, target_root_str) =
            self.runtime.resolve_canonical_dir_input(cwd)?;
        let child_cwd = cwd_was_explicit.then_some(canonical_cwd_str);

        let root_group =
            self.runtime
                .create_profile_root_group(&target_root_str, &profile_cfg.name, None)?;
        self.runtime.emit_group_created(&root_group);

        let existing_threads = self.runtime.storage.list_threads().map_err(storage_err)?;
        let explicit_custom = normalize_custom_name(title);
        let default_title = self
            .runtime
            .next_child_agent_title(&existing_threads, false);

        let root_node = ConversationNode::new_root(AuthorRole::System, "");
        if let Err(err) = self
            .runtime
            .storage
            .insert_node(&root_node)
            .map_err(storage_err)
        {
            self.rollback_created_root_group(&root_group);
            return Err(err);
        }
        let created = match self.runtime.insert_new_thread_with_anchor_and_profile(
            root_node.id,
            default_title,
            explicit_custom,
            Some(root_group.id),
            ThreadKind::Agent,
            child_cwd,
            resolved_provider,
            Some(target_root_str),
            Some(profile_cfg.name),
        ) {
            Ok(created) => created,
            Err(err) => {
                self.rollback_created_root_group(&root_group);
                return Err(err);
            }
        };
        if let Ok(mut state) = self.runtime.lock() {
            state.last_node = Some(root_node.id);
        }
        self.runtime
            .emit_thread_created_with_turns(&created, false, Vec::new())
            .await
    }

    pub(super) async fn focus_or_create_workspace_profile(
        &self,
        cwd: &Path,
        preferred_kind: Option<ThreadKind>,
        profile_id: Option<&str>,
    ) -> Result<ThreadId, EngineError> {
        if matches!(preferred_kind, Some(ThreadKind::Group)) {
            return Err(EngineError::InvalidParams(
                "cannot focus workspace root as a group thread".to_string(),
            ));
        }
        if !cwd.is_dir() {
            return Err(EngineError::InvalidParams(format!(
                "workspace cwd does not exist or is not a directory: {}",
                cwd.display()
            )));
        }
        let raw_cwd = cwd.to_string_lossy().into_owned();
        let (canonical_cwd, target_root, canonical_cwd_str, target_root_str) =
            self.runtime.resolve_canonical_dir_input(Some(&raw_cwd))?;
        let profile_cfg = self.runtime.resolve_profile_config(profile_id)?;

        self.runtime.try_migrate_legacy_for_anchor(&target_root);

        let threads = self.runtime.storage.list_threads().map_err(storage_err)?;
        let existing_group = threads.iter().find(|t| {
            t.parent_thread_id.is_none()
                && t.kind == ThreadKind::Group
                && self
                    .runtime
                    .thread_matches_workspace_target(t, &canonical_cwd, &target_root)
                && normalized_opt(t.profile_id.as_deref())
                    .unwrap_or_else(|| DEFAULT_PROFILE_NAME.to_string())
                    == profile_cfg.name
        });

        let (root_group, group_created) = match existing_group {
            Some(group) => {
                let descendants = self.runtime.collect_descendant_ids(&threads, group.id);
                let find_child = |kind: ThreadKind| {
                    threads
                        .iter()
                        .find(|t| t.parent_thread_id == Some(group.id) && t.kind == kind)
                        .or_else(|| {
                            threads
                                .iter()
                                .find(|t| descendants.contains(&t.id) && t.kind == kind)
                        })
                };
                let existing_child = match preferred_kind {
                    None => {
                        find_child(ThreadKind::Agent).or_else(|| find_child(ThreadKind::Terminal))
                    }
                    Some(ThreadKind::Agent) => find_child(ThreadKind::Agent),
                    Some(ThreadKind::Terminal) => find_child(ThreadKind::Terminal),
                    Some(ThreadKind::Group) => None,
                };
                if let Some(child) = existing_child {
                    return Ok(child.id);
                }
                (group.clone(), false)
            }
            None => {
                let created = self.runtime.create_profile_root_group(
                    &target_root_str,
                    &profile_cfg.name,
                    None,
                )?;
                (created, true)
            }
        };

        if preferred_kind == Some(ThreadKind::Terminal) {
            if group_created {
                self.runtime.emit_group_created(&root_group);
            }
            let pty_service = PtyTerminalService::new(Arc::clone(&self.runtime));
            let created = match pty_service
                .create_terminal(
                    Some(&root_group.id.0.to_string()),
                    None,
                    Some(&canonical_cwd_str),
                    24,
                    80,
                )
                .await
            {
                Ok(created) => created,
                Err(err) => {
                    if group_created {
                        self.rollback_created_root_group(&root_group);
                    }
                    return Err(err);
                }
            };
            return match parse_typed_id(&created.thread_id) {
                Some(tid) => Ok(tid),
                None => {
                    if group_created {
                        self.rollback_created_root_group(&root_group);
                    }
                    Err(EngineError::Storage(
                        "created terminal thread id invalid".to_string(),
                    ))
                }
            };
        }

        if group_created {
            self.runtime.emit_group_created(&root_group);
        }
        let child_title = root_title_for_workspace(&target_root);
        let resolved_provider = match self
            .runtime
            .resolve_default_provider_for_profile(&profile_cfg, None)
        {
            Ok(p) => p,
            Err(err) => {
                if group_created {
                    self.rollback_created_root_group(&root_group);
                }
                return Err(err);
            }
        };
        let root_node = ConversationNode::new_root(AuthorRole::System, "");
        if let Err(err) = self
            .runtime
            .storage
            .insert_node(&root_node)
            .map_err(storage_err)
        {
            if group_created {
                self.rollback_created_root_group(&root_group);
            }
            return Err(err);
        }
        let created = match self.runtime.insert_new_thread_with_anchor_and_profile(
            root_node.id,
            child_title,
            None,
            Some(root_group.id),
            ThreadKind::Agent,
            Some(canonical_cwd_str),
            resolved_provider,
            Some(target_root_str),
            Some(profile_cfg.name),
        ) {
            Ok(created) => created,
            Err(err) => {
                if group_created {
                    self.rollback_created_root_group(&root_group);
                }
                return Err(err);
            }
        };
        if let Ok(mut state) = self.runtime.lock() {
            state.last_node = Some(root_node.id);
        }
        let _ = self
            .runtime
            .emit_thread_created_with_turns(&created, false, Vec::new())
            .await?;
        Ok(created.id)
    }

    pub(super) async fn list_profiles(&self) -> Result<Vec<ProfileSummary>, EngineError> {
        let Some(prefs) = self.runtime.prefs.as_ref() else {
            return Ok(vec![ProfileConfig::builtin_default().summary(true)]);
        };
        prefs
            .list_profile_summaries()
            .map_err(|e| EngineError::Storage(e.to_string()))
    }

    pub(super) async fn set_default_profile(&self, name: &str) -> Result<(), EngineError> {
        let Some(prefs) = self.runtime.prefs.as_ref() else {
            let normalized = validate_profile_name(name)
                .map_err(|e| EngineError::InvalidParams(e.to_string()))?;
            if normalized != DEFAULT_PROFILE_NAME {
                return Err(EngineError::InvalidParams(format!(
                    "unknown profile `{normalized}`"
                )));
            }
            if let Ok(mut startup) = self.runtime.startup_profile_name.lock() {
                *startup = None;
            }
            return Ok(());
        };
        prefs.set_default_profile(name).map_err(|e| {
            let msg = e.to_string();
            if msg.contains("unknown profile")
                || msg.contains("invalid profile")
                || msg.contains("empty")
            {
                EngineError::InvalidParams(msg)
            } else {
                EngineError::Storage(msg)
            }
        })?;
        if let Ok(mut startup) = self.runtime.startup_profile_name.lock() {
            *startup = None;
        }
        Ok(())
    }
}
