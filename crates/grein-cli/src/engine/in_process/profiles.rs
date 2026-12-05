use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use grein_core::model::{
    Anchor, AnchorId, AuthorRole, ConversationNode, NodeId, Thread, ThreadId, ThreadKind,
    ThreadStatus,
};
use grein_core::port::dto::{EngineStreamEvent, HydratedThread, ProfileSummary, ThreadMeta};
use grein_core::profiles::{validate_profile_name, ProfileConfig, DEFAULT_PROFILE_NAME};

use super::super::types::{
    normalize_custom_name, parse_typed_id, slugify_anchor, storage_err, thread_to_summary,
    EngineError, ThreadSummary, INTERNAL_ROOT_CONTENT,
};
use super::{EngineRuntime, InProcessEngine};

fn normalized_opt(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
}

pub(super) fn root_title_for_workspace(ws_root: &Path) -> String {
    ws_root
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Workspace")
        .to_string()
}

fn canonicalize_lossy(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

impl EngineRuntime {
    pub(super) fn default_profile_name(&self) -> String {
        if let Some(startup) = normalized_opt(self.startup_profile_name.as_deref()) {
            if let Ok(valid) = validate_profile_name(&startup) {
                return valid;
            }
        }
        if let Some(prefs) = self.prefs.as_ref() {
            if let Ok(name) = prefs.default_profile() {
                if let Ok(valid) = validate_profile_name(&name) {
                    return valid;
                }
            }
        }
        DEFAULT_PROFILE_NAME.to_string()
    }

    pub(super) fn resolve_profile_config(
        &self,
        raw_name: Option<&str>,
    ) -> Result<ProfileConfig, EngineError> {
        let name = match raw_name.map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => validate_profile_name(raw)
                .map_err(|e| EngineError::InvalidParams(e.to_string()))?,
            None => self.default_profile_name(),
        };

        if let Some(prefs) = self.prefs.as_ref() {
            match prefs
                .get_profile(&name)
                .map_err(|e| EngineError::Storage(e.to_string()))?
            {
                Some(cfg) => return Ok(cfg),
                None if name == DEFAULT_PROFILE_NAME => return Ok(ProfileConfig::builtin_default()),
                None => {
                    return Err(EngineError::InvalidParams(format!(
                        "unknown profile `{name}`"
                    )));
                }
            }
        }

        if name == DEFAULT_PROFILE_NAME {
            Ok(ProfileConfig::builtin_default())
        } else {
            Err(EngineError::InvalidParams(format!(
                "unknown profile `{name}`"
            )))
        }
    }

    pub(super) fn resolve_profile_config_or_default(&self, profile_id: &str) -> ProfileConfig {
        let normalized = normalized_opt(Some(profile_id))
            .and_then(|s| validate_profile_name(&s).ok())
            .unwrap_or_else(|| DEFAULT_PROFILE_NAME.to_string());
        if let Some(prefs) = self.prefs.as_ref() {
            if let Ok(Some(cfg)) = prefs.get_profile(&normalized) {
                return cfg;
            }
        }
        ProfileConfig::builtin_default()
    }

    pub(super) fn resolve_thread_root_and_profile(&self, thread: &Thread) -> (ThreadId, String) {
        let mut seen = HashSet::new();
        let mut current = thread.clone();
        seen.insert(current.id);
        while let Some(pid) = current.parent_thread_id {
            if !seen.insert(pid) {
                break;
            }
            let Ok(Some(parent)) = self.storage.get_thread(&pid) else {
                break;
            };
            current = parent;
        }
        let profile = normalized_opt(current.profile_id.as_deref())
            .or_else(|| normalized_opt(thread.profile_id.as_deref()))
            .unwrap_or_else(|| DEFAULT_PROFILE_NAME.to_string());
        (current.id, profile)
    }

    pub(super) fn resolve_thread_profile_id(&self, thread: &Thread) -> String {
        self.resolve_thread_root_and_profile(thread).1
    }

    pub(super) fn is_root_or_group_parent(
        &self,
        parent_thread_id: Option<ThreadId>,
    ) -> Result<bool, EngineError> {
        let Some(pid) = parent_thread_id else {
            return Ok(true);
        };
        let parent = self.storage.get_thread(&pid).map_err(storage_err)?;
        Ok(parent.is_some_and(|t| t.kind == ThreadKind::Group))
    }

    pub(super) fn is_direct_root_agent(&self, threads: &[Thread], thread: &Thread) -> bool {
        if thread.kind != ThreadKind::Agent {
            return false;
        }
        let first_agent_id = threads
            .iter()
            .find(|t| t.kind == ThreadKind::Agent)
            .map(|t| t.id);
        if first_agent_id != Some(thread.id) {
            return false;
        }
        match thread.parent_thread_id {
            None => true,
            Some(pid) => threads
                .iter()
                .find(|t| t.id == pid)
                .is_some_and(|p| p.kind == ThreadKind::Group && p.parent_thread_id.is_none()),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn insert_new_thread_with_anchor_and_profile(
        &self,
        parent_node_id: NodeId,
        default_title: String,
        custom_name: Option<String>,
        parent_thread_id: Option<ThreadId>,
        kind: ThreadKind,
        cwd: Option<String>,
        agent_provider: Option<String>,
        workspace_root: Option<String>,
        profile_id: Option<String>,
    ) -> Result<Thread, EngineError> {
        let anchor_title = custom_name.as_deref().unwrap_or(&default_title);
        let anchor_id = AnchorId::new();
        let anchor = Anchor {
            level: 1,
            title: anchor_title.to_string(),
            slug: slugify_anchor(anchor_title),
            line_number: 1,
        };
        self.storage
            .insert_anchor(&anchor_id.0, &anchor)
            .map_err(storage_err)?;

        let mut thread = Thread::new(
            ThreadId::new_v7(),
            parent_node_id,
            anchor_id,
            parent_node_id,
            ThreadStatus::Idle,
        )
        .with_kind(kind)
        .with_title(default_title)
        .with_custom_name(custom_name);
        thread.parent_thread_id = parent_thread_id;
        thread.agent_provider = agent_provider;
        if let Some(dir) = cwd {
            thread = thread.with_cwd(dir);
        }
        if let Some(ws_root) = workspace_root {
            thread = thread.with_workspace_root(ws_root);
        }
        if let Some(prof) = normalized_opt(profile_id.as_deref()) {
            thread = thread.with_profile_id(prof);
        }
        self.storage.insert_thread(&thread).map_err(storage_err)?;
        self.storage
            .get_thread(&thread.id)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::Storage("created thread missing".to_string()))
    }

    pub(super) fn resolve_default_provider_for_profile(
        &self,
        profile: &ProfileConfig,
        explicit_provider: Option<&str>,
    ) -> Result<Option<String>, EngineError> {
        if let Some(raw) = explicit_provider.map(str::trim).filter(|s| !s.is_empty()) {
            return Ok(Some(self.require_available_provider(raw)?.id.clone()));
        }
        if let Some(preferred) = profile
            .default_agent_provider
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Some(p) = self.find_provider(preferred).filter(|p| p.available) {
                return Ok(Some(p.id.clone()));
            }
        }
        Ok(self.effective_available_default_provider_id())
    }

    pub(super) fn create_profile_root_group(
        &self,
        canonical_root: &str,
        profile_id: &str,
        custom_name: Option<String>,
    ) -> Result<Thread, EngineError> {
        let root_node = ConversationNode::new_root(AuthorRole::System, "");
        self.storage
            .insert_node(&root_node)
            .map_err(storage_err)?;
        let title = root_title_for_workspace(Path::new(canonical_root));
        let group = self.insert_new_thread_with_anchor_and_profile(
            root_node.id,
            title,
            custom_name,
            None,
            ThreadKind::Group,
            None,
            None,
            Some(canonical_root.to_string()),
            Some(profile_id.to_string()),
        )?;
        if let Ok(mut state) = self.lock() {
            state.last_node = Some(root_node.id);
        }
        Ok(group)
    }

    pub(super) fn ensure_profile_root_group(
        &self,
        canonical_cwd: &Path,
        target_root: &Path,
        profile_id: &str,
    ) -> Result<(Thread, bool), EngineError> {
        let threads = self.storage.list_threads().map_err(storage_err)?;
        let target_prof = normalized_opt(Some(profile_id))
            .unwrap_or_else(|| DEFAULT_PROFILE_NAME.to_string());
        if let Some(existing) = threads.iter().find(|t| {
            t.parent_thread_id.is_none()
                && t.kind == ThreadKind::Group
                && self.thread_matches_workspace_target(t, canonical_cwd, target_root)
                && normalized_opt(t.profile_id.as_deref())
                    .unwrap_or_else(|| DEFAULT_PROFILE_NAME.to_string())
                    == target_prof
        }) {
            return Ok((existing.clone(), false));
        }

        let target_root_str = target_root
            .to_str()
            .ok_or_else(|| EngineError::InvalidParams("workspace root is not valid UTF-8".into()))?;
        let created = self.create_profile_root_group(target_root_str, &target_prof, None)?;
        Ok((created, true))
    }

    pub(super) fn emit_group_created(&self, group: &Thread) {
        let summary = thread_to_summary(group, false);
        self.emit_tui(EngineStreamEvent::ThreadCreated {
            thread: HydratedThread {
                id: summary.thread_id,
                title: summary.title,
                custom_name: summary.custom_name,
                agent_provider: summary.agent_provider,
                turns: Vec::new(),
            },
        });
    }

    pub(super) fn enrich_thread_metadata_profiles(
        &self,
        meta: &mut [ThreadMeta],
        threads: &[Thread],
    ) {
        let by_id: HashMap<ThreadId, &Thread> = threads.iter().map(|t| (t.id, t)).collect();
        let mut profiles: HashMap<String, ProfileConfig> = HashMap::new();
        if let Some(prefs) = self.prefs.as_ref() {
            if let Ok(list) = prefs.list_profiles() {
                for cfg in list {
                    profiles.insert(cfg.name.clone(), cfg);
                }
            }
        }
        profiles
            .entry(DEFAULT_PROFILE_NAME.to_string())
            .or_insert_with(ProfileConfig::builtin_default);

        for entry in meta.iter_mut() {
            let Some(tid) = parse_typed_id::<ThreadId>(&entry.thread_id) else {
                continue;
            };
            let Some(thread) = by_id.get(&tid) else {
                continue;
            };
            let mut seen = HashSet::new();
            let mut cur = *thread;
            seen.insert(cur.id);
            while let Some(pid) = cur.parent_thread_id {
                if !seen.insert(pid) {
                    break;
                }
                let Some(parent) = by_id.get(&pid) else {
                    break;
                };
                cur = *parent;
            }
            let effective_prof = normalized_opt(cur.profile_id.as_deref())
                .or_else(|| normalized_opt(thread.profile_id.as_deref()))
                .unwrap_or_else(|| DEFAULT_PROFILE_NAME.to_string());

            entry.profile_id = Some(effective_prof.clone());
            if let Some(cfg) = profiles.get(&effective_prof) {
                let badge = cfg.effective_badge();
                entry.profile_badge_tone = badge
                    .as_ref()
                    .map(|_| cfg.badge_tone.as_str().to_string());
                entry.profile_badge = badge;
                entry.profile_prompt_on_enter = cfg.prompt_on_enter;
            } else if effective_prof != DEFAULT_PROFILE_NAME {
                entry.profile_badge = Some(effective_prof.to_ascii_uppercase());
                entry.profile_badge_tone = Some("info".to_string());
                entry.profile_prompt_on_enter = false;
            } else {
                entry.profile_badge = None;
                entry.profile_badge_tone = None;
                entry.profile_prompt_on_enter = false;
            }
        }
    }

    pub(super) fn collect_descendant_ids(
        &self,
        threads: &[Thread],
        root_tid: ThreadId,
    ) -> HashSet<ThreadId> {
        let mut children_map: HashMap<ThreadId, Vec<ThreadId>> = HashMap::new();
        for t in threads {
            if let Some(pid) = t.parent_thread_id {
                children_map.entry(pid).or_default().push(t.id);
            }
        }
        let mut result = HashSet::new();
        let mut stack = vec![root_tid];
        while let Some(cur) = stack.pop() {
            if let Some(kids) = children_map.get(&cur) {
                for &kid in kids {
                    if result.insert(kid) {
                        stack.push(kid);
                    }
                }
            }
        }
        result
    }
}

impl InProcessEngine {
    pub(super) fn resolve_canonical_dir_input(
        &self,
        cwd: Option<&str>,
    ) -> Result<(PathBuf, PathBuf, String, String), EngineError> {
        let dir = match cwd.map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => {
                let path = PathBuf::from(raw);
                if !path.is_dir() {
                    return Err(EngineError::InvalidParams(format!(
                        "root cwd does not exist or is not a directory: {}",
                        path.display()
                    )));
                }
                path
            }
            None => self.runtime.cwd.clone(),
        };
        let canonical_cwd = canonicalize_lossy(&dir);
        let canonical_cwd_str = canonical_cwd
            .to_str()
            .map(ToOwned::to_owned)
            .ok_or_else(|| EngineError::InvalidParams("root cwd is not valid UTF-8".into()))?;
        let target_root = self.runtime.resolve_canonical_workspace_root(&canonical_cwd);
        let target_root_str = target_root
            .to_str()
            .map(ToOwned::to_owned)
            .ok_or_else(|| {
                EngineError::InvalidParams("workspace root is not valid UTF-8".into())
            })?;
        Ok((canonical_cwd, target_root, canonical_cwd_str, target_root_str))
    }

    pub(super) fn next_child_agent_title(
        &self,
        threads: &[Thread],
        for_main: bool,
    ) -> String {
        if for_main && !threads.iter().any(|t| t.kind == ThreadKind::Agent) {
            return "Main".to_string();
        }
        let mut n = threads
            .iter()
            .filter(|t| {
                t.kind == ThreadKind::Agent
                    && t.parent_thread_id
                        .and_then(|pid| threads.iter().find(|p| p.id == pid))
                        .is_none_or(|p| p.kind == ThreadKind::Group && p.parent_thread_id.is_none())
            })
            .count()
            + 1;
        while threads.iter().any(|t| t.title == format!("Root {n}")) {
            n += 1;
        }
        format!("Root {n}")
    }

    pub(super) async fn ensure_main_thread_profile_impl(&self) -> Result<ThreadSummary, EngineError> {
        let (canonical_cwd, target_root, _, _) = self.resolve_canonical_dir_input(None)?;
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
            if let Some(agent) = threads.iter().find(|t| {
                t.kind == ThreadKind::Agent && t.parent_thread_id == Some(group.id)
            }) {
                let is_first = threads.first().is_some_and(|t| t.id == agent.id);
                return Ok(thread_to_summary(agent, is_first));
            }
        } else {
            for g in &matching_groups {
                if let Some(agent) = threads.iter().find(|t| {
                    t.kind == ThreadKind::Agent && t.parent_thread_id == Some(g.id)
                }) {
                    let is_first = threads.first().is_some_and(|t| t.id == agent.id);
                    return Ok(thread_to_summary(agent, is_first));
                }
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

        let (group, _) = self
            .runtime
            .ensure_profile_root_group(&canonical_cwd, &target_root, &default_profile)?;
        let profile_cfg = self.runtime.resolve_profile_config_or_default(&default_profile);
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

        let title = self.next_child_agent_title(&threads, true);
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

    pub(super) async fn create_root_with_profile_impl(
        &self,
        title: Option<&str>,
        cwd: Option<&str>,
        profile_id: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        self.create_root_with_profile_and_provider_impl(title, cwd, profile_id, None)
            .await
    }

    pub(super) async fn create_root_with_profile_and_provider_impl(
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
        let (_, _, canonical_cwd_str, target_root_str) = self.resolve_canonical_dir_input(cwd)?;
        let child_cwd = cwd_was_explicit.then_some(canonical_cwd_str);

        let root_group = self.runtime.create_profile_root_group(
            &target_root_str,
            &profile_cfg.name,
            None,
        )?;
        self.runtime.emit_group_created(&root_group);

        let existing_threads = self.runtime.storage.list_threads().map_err(storage_err)?;
        let explicit_custom = normalize_custom_name(title);
        let default_title = self.next_child_agent_title(&existing_threads, false);

        let root_node = ConversationNode::new_root(AuthorRole::System, "");
        self.runtime
            .storage
            .insert_node(&root_node)
            .map_err(storage_err)?;
        let created = self.runtime.insert_new_thread_with_anchor_and_profile(
            root_node.id,
            default_title,
            explicit_custom,
            Some(root_group.id),
            ThreadKind::Agent,
            child_cwd,
            resolved_provider,
            Some(target_root_str),
            Some(profile_cfg.name),
        )?;
        if let Ok(mut state) = self.runtime.lock() {
            state.last_node = Some(root_node.id);
        }
        self.runtime
            .emit_thread_created_with_turns(&created, false, Vec::new())
    }

    pub(super) async fn focus_or_create_workspace_profile_impl(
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
            self.resolve_canonical_dir_input(Some(&raw_cwd))?;
        let profile_cfg = self.runtime.resolve_profile_config(profile_id)?;

        self.try_migrate_legacy_for_anchor(&target_root);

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
                let find_child = |kind: ThreadKind| {
                    threads
                        .iter()
                        .find(|t| t.parent_thread_id == Some(group.id) && t.kind == kind)
                };
                let existing_child = match preferred_kind {
                    None => find_child(ThreadKind::Agent)
                        .or_else(|| find_child(ThreadKind::Terminal)),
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
            let created = self
                .create_terminal_impl(
                    Some(&root_group.id.0.to_string()),
                    None,
                    Some(&canonical_cwd_str),
                    24,
                    80,
                )
                .await?;
            return parse_typed_id(&created.thread_id).ok_or_else(|| {
                EngineError::Storage("created terminal thread id invalid".to_string())
            });
        }

        if group_created {
            self.runtime.emit_group_created(&root_group);
        }
        let child_title = root_title_for_workspace(&target_root);
        let resolved_provider = self
            .runtime
            .resolve_default_provider_for_profile(&profile_cfg, None)?;
        let root_node = ConversationNode::new_root(AuthorRole::System, "");
        self.runtime
            .storage
            .insert_node(&root_node)
            .map_err(storage_err)?;
        let created = self.runtime.insert_new_thread_with_anchor_and_profile(
            root_node.id,
            child_title,
            None,
            Some(root_group.id),
            ThreadKind::Agent,
            Some(canonical_cwd_str),
            resolved_provider,
            Some(target_root_str),
            Some(profile_cfg.name),
        )?;
        if let Ok(mut state) = self.runtime.lock() {
            state.last_node = Some(root_node.id);
        }
        let _ = self
            .runtime
            .emit_thread_created_with_turns(&created, false, Vec::new())?;
        Ok(created.id)
    }

    pub(super) async fn list_profiles_impl(&self) -> Result<Vec<ProfileSummary>, EngineError> {
        let Some(prefs) = self.runtime.prefs.as_ref() else {
            return Ok(vec![ProfileConfig::builtin_default().summary(true)]);
        };
        prefs
            .list_profile_summaries()
            .map_err(|e| EngineError::Storage(e.to_string()))
    }

    pub(super) async fn set_default_profile_impl(&self, name: &str) -> Result<(), EngineError> {
        let Some(prefs) = self.runtime.prefs.as_ref() else {
            let normalized = validate_profile_name(name)
                .map_err(|e| EngineError::InvalidParams(e.to_string()))?;
            if normalized != DEFAULT_PROFILE_NAME {
                return Err(EngineError::InvalidParams(format!(
                    "unknown profile `{normalized}`"
                )));
            }
            return Ok(());
        };
        prefs.set_default_profile(name).map_err(|e| {
            let msg = e.to_string();
            if msg.contains("unknown profile") || msg.contains("invalid profile") || msg.contains("empty")
            {
                EngineError::InvalidParams(msg)
            } else {
                EngineError::Storage(msg)
            }
        })
    }

    pub(super) async fn delete_thread_profile_aware_impl(
        &self,
        thread_id: &str,
    ) -> Result<String, EngineError> {
        let tid: ThreadId = parse_typed_id(thread_id)
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
        let initial_threads = self.runtime.storage.list_threads().map_err(storage_err)?;
        if !initial_threads.iter().any(|t| t.id == tid) {
            return Err(EngineError::NotFound(format!("thread {thread_id}")));
        }

        let _turn_guard = self.runtime.acquire_thread_turn_lock(thread_id).await?;
        let threads = self.runtime.storage.list_threads().map_err(storage_err)?;
        let deleted_thread = threads
            .iter()
            .find(|t| t.id == tid)
            .cloned()
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;

        let is_profile_root = deleted_thread.kind == ThreadKind::Group
            && deleted_thread.parent_thread_id.is_none();
        let descendants = if is_profile_root {
            self.runtime.collect_descendant_ids(&threads, tid)
        } else {
            HashSet::new()
        };

        let remaining_non_group = threads
            .iter()
            .filter(|t| {
                t.kind != ThreadKind::Group && t.id != tid && !descendants.contains(&t.id)
            })
            .count();
        if remaining_non_group == 0 {
            return Err(EngineError::InvalidParams(
                "cannot delete the only thread".to_string(),
            ));
        }

        let meta_before = self.runtime.compute_thread_metadata()?;
        let parent_thread_id = meta_before
            .into_iter()
            .find(|m| m.thread_id == thread_id)
            .and_then(|m| m.parent_thread_id);

        let mut delete_order: Vec<Thread> = threads
            .iter()
            .filter(|t| descendants.contains(&t.id))
            .cloned()
            .collect();
        delete_order.reverse();
        delete_order.push(deleted_thread.clone());

        for victim in &delete_order {
            let victim_id_str = victim.id.0.to_string();
            let removed_pty = self
                .runtime
                .active_pty_sessions
                .lock()
                .ok()
                .and_then(|mut map| map.remove(&victim_id_str));
            if let Ok(mut pending) = self.runtime.pending_pty_sizes.lock() {
                pending.remove(&victim_id_str);
            }
            if let Ok(mut exited) = self.runtime.pty_exited_threads.lock() {
                exited.remove(&victim_id_str);
            }
            if let Some(pty_session) = removed_pty {
                let _ = tokio::task::spawn_blocking(move || drop(pty_session)).await;
            }

            let removed_session = {
                let mut state = self.runtime.lock()?;
                state.pending_thread_config.remove(&victim_id_str);
                let removed = state.active_acp_sessions.remove(&victim_id_str).map(|s| {
                    (
                        s.session_id.clone(),
                        s.driver_gen,
                        s.provider_id.clone(),
                        s.driver_scope_key.clone(),
                    )
                });
                let removed_sid = removed.as_ref().map(|(sid, _, _, _)| sid.as_str());
                EngineRuntime::prune_pending_permissions_locked(
                    &mut state,
                    Some(&victim_id_str),
                    removed_sid,
                );
                removed
            };
            self.runtime.clear_thread_from_all_observers(&victim_id_str);

            if let Some((session_id, driver_gen, provider_id, driver_scope_key)) = removed_session
            {
                if let Some(provider) = self.runtime.providers.get(&provider_id) {
                    provider
                        .close_session_if_running(&driver_scope_key, &session_id, driver_gen)
                        .await;
                }
            }

            if !is_profile_root {
                let reparent_target = victim
                    .parent_thread_id
                    .as_ref()
                    .filter(|pid| **pid != victim.id && threads.iter().any(|t| t.id == **pid));
                self.runtime
                    .storage
                    .reparent_child_threads(&victim.id, reparent_target)
                    .map_err(storage_err)?;
            }
            self.runtime
                .storage
                .delete_thread(&victim.id)
                .map_err(storage_err)?;
            if let Ok(mut state) = self.runtime.lock() {
                state.thread_turn_locks.remove(&victim_id_str);
            }
        }

        if is_profile_root {
            self.runtime.teardown_pod_scope(thread_id);
        }

        let remaining = self.runtime.storage.list_threads().map_err(storage_err)?;
        if let Ok(mut state) = self.runtime.lock() {
            state.last_node = remaining.first().map(|t| t.active_leaf_id);
        }

        let next_active_thread_id = parent_thread_id
            .filter(|pid| {
                remaining
                    .iter()
                    .any(|t| t.id.0.to_string() == *pid && t.kind != ThreadKind::Group)
            })
            .or_else(|| {
                remaining
                    .iter()
                    .find(|t| t.kind != ThreadKind::Group)
                    .map(|t| t.id.0.to_string())
            })
            .or_else(|| remaining.first().map(|t| t.id.0.to_string()))
            .unwrap_or_default();

        let meta_after = self.runtime.compute_thread_metadata()?;
        for victim in &delete_order {
            self.runtime.emit_tui(EngineStreamEvent::ThreadDeleted {
                thread_id: victim.id.0.to_string(),
                next_active_thread_id: next_active_thread_id.clone(),
            });
        }
        self.runtime
            .emit_tui(EngineStreamEvent::ThreadMetadataUpdated { meta: meta_after });
        Ok(next_active_thread_id)
    }

    pub async fn create_root_with_profile(
        &self,
        title: Option<&str>,
        cwd: Option<&str>,
        profile_id: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        super::super::ports::ThreadUseCasePort::create_root_with_profile(
            self, title, cwd, profile_id,
        )
        .await
    }

    pub async fn focus_or_create_workspace_for_mode_and_profile(
        &self,
        cwd: &Path,
        kind: ThreadKind,
        profile_id: Option<&str>,
    ) -> Result<ThreadId, EngineError> {
        super::super::ports::ThreadUseCasePort::focus_or_create_workspace_for_mode_and_profile(
            self, cwd, kind, profile_id,
        )
        .await
    }

    pub async fn list_profiles(&self) -> Result<Vec<ProfileSummary>, EngineError> {
        super::super::ports::ThreadUseCasePort::list_profiles(self).await
    }

    pub async fn set_default_profile(&self, name: &str) -> Result<(), EngineError> {
        super::super::ports::ThreadUseCasePort::set_default_profile(self, name).await
    }
}
