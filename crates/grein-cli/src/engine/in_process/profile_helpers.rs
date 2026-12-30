use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use grein_core::model::{
    Anchor, AnchorId, AuthorRole, ConversationNode, NodeId, Thread, ThreadId, ThreadKind,
    ThreadStatus,
};
use grein_core::port::dto::{EngineStreamEvent, HydratedThread, ThreadMeta};
use grein_core::profiles::{validate_profile_name, ProfileConfig, DEFAULT_PROFILE_NAME};
use grein_core::remote_group::RemoteGroupTarget;

use super::super::types::{
    parse_typed_id, slugify_anchor, storage_err, thread_to_summary, EngineError,
};
use super::EngineRuntime;

pub(super) fn normalized_opt(raw: Option<&str>) -> Option<String> {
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
        let startup = self
            .startup_profile_name
            .lock()
            .ok()
            .and_then(|g| normalized_opt(g.as_deref()));
        if let Some(startup) = startup {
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
            Some(raw) => {
                validate_profile_name(raw).map_err(|e| EngineError::InvalidParams(e.to_string()))?
            }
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

    pub(super) fn insert_remote_group_thread(
        &self,
        parent_node_id: NodeId,
        default_title: String,
        custom_name: Option<String>,
        parent_thread_id: Option<ThreadId>,
        profile_id: Option<String>,
        remote_target: RemoteGroupTarget,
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
        .with_kind(ThreadKind::Group)
        .with_title(default_title)
        .with_custom_name(custom_name)
        .with_remote_target(remote_target);
        thread.parent_thread_id = parent_thread_id;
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
            return Ok(Some(
                self.driver_registry
                    .require_available_provider(raw)?
                    .id
                    .clone(),
            ));
        }
        if let Some(preferred) = profile
            .default_agent_provider
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Some(p) = self
                .driver_registry
                .find_provider(preferred)
                .filter(|p| p.available)
            {
                return Ok(Some(p.id.clone()));
            }
        }
        Ok(self
            .driver_registry
            .effective_available_default_provider(self.prefs.as_ref())
            .map(|p| p.id.clone()))
    }

    pub(super) fn create_profile_root_group(
        &self,
        canonical_root: &str,
        profile_id: &str,
        custom_name: Option<String>,
    ) -> Result<Thread, EngineError> {
        let root_node = ConversationNode::new_root(AuthorRole::System, "");
        self.storage.insert_node(&root_node).map_err(storage_err)?;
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
        let target_prof =
            normalized_opt(Some(profile_id)).unwrap_or_else(|| DEFAULT_PROFILE_NAME.to_string());
        if let Some(existing) = threads.iter().find(|t| {
            t.parent_thread_id.is_none()
                && t.kind == ThreadKind::Group
                && t.remote_target.is_none()
                && self.thread_matches_workspace_target(t, canonical_cwd, target_root)
                && normalized_opt(t.profile_id.as_deref())
                    .unwrap_or_else(|| DEFAULT_PROFILE_NAME.to_string())
                    == target_prof
        }) {
            return Ok((existing.clone(), false));
        }

        let target_root_str = target_root.to_str().ok_or_else(|| {
            EngineError::InvalidParams("workspace root is not valid UTF-8".into())
        })?;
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
                status: summary.status,
                turns: Vec::new(),
                ..HydratedThread::default()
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
                entry.profile_badge_tone =
                    badge.as_ref().map(|_| cfg.badge_tone.as_str().to_string());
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
                    if kid != root_tid && result.insert(kid) {
                        stack.push(kid);
                    }
                }
            }
        }
        result
    }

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
            None => self.cwd.clone(),
        };
        let canonical_cwd = canonicalize_lossy(&dir);
        let canonical_cwd_str = canonical_cwd
            .to_str()
            .map(ToOwned::to_owned)
            .ok_or_else(|| EngineError::InvalidParams("root cwd is not valid UTF-8".into()))?;
        let target_root = self.resolve_canonical_workspace_root(&canonical_cwd);
        let target_root_str = target_root.to_str().map(ToOwned::to_owned).ok_or_else(|| {
            EngineError::InvalidParams("workspace root is not valid UTF-8".into())
        })?;
        Ok((
            canonical_cwd,
            target_root,
            canonical_cwd_str,
            target_root_str,
        ))
    }

    pub(super) fn next_child_agent_title(&self, threads: &[Thread], for_main: bool) -> String {
        if for_main && !threads.iter().any(|t| t.kind == ThreadKind::Agent) {
            return "Main".to_string();
        }
        let by_id: HashMap<ThreadId, &Thread> = threads.iter().map(|t| (t.id, t)).collect();
        let titles: HashSet<&str> = threads.iter().map(|t| t.title.as_str()).collect();
        let mut n = threads
            .iter()
            .filter(|t| {
                t.kind == ThreadKind::Agent
                    && t.parent_thread_id
                        .and_then(|pid| by_id.get(&pid).copied())
                        .is_none_or(|p| p.kind == ThreadKind::Group && p.parent_thread_id.is_none())
            })
            .count()
            + 1;
        while titles.contains(format!("Root {n}").as_str()) {
            n += 1;
        }
        format!("Root {n}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::in_process::InProcessEngine;

    fn make_thread(
        id: ThreadId,
        title: &str,
        kind: ThreadKind,
        parent_thread_id: Option<ThreadId>,
    ) -> Thread {
        let root = NodeId::new_v7();
        let mut t = Thread::new(id, root, AnchorId::new_v7(), root, ThreadStatus::Idle)
            .with_kind(kind)
            .with_title(title);
        t.parent_thread_id = parent_thread_id;
        t
    }

    #[test]
    fn next_child_agent_title_handles_sequential_gapped_and_nested_threads() {
        let engine = InProcessEngine::in_memory().expect("in_memory");
        let rt = &engine.runtime;

        assert_eq!(rt.next_child_agent_title(&[], true), "Main");
        assert_eq!(rt.next_child_agent_title(&[], false), "Root 1");

        let root_group = make_thread(ThreadId::new_v7(), "Workspace", ThreadKind::Group, None);
        let main = make_thread(
            ThreadId::new_v7(),
            "Main",
            ThreadKind::Agent,
            Some(root_group.id),
        );
        let root2 = make_thread(
            ThreadId::new_v7(),
            "Root 2",
            ThreadKind::Agent,
            Some(root_group.id),
        );
        let nested_child = make_thread(
            ThreadId::new_v7(),
            "Root 3",
            ThreadKind::Agent,
            Some(main.id),
        );
        let sequential = vec![root_group.clone(), main.clone(), root2.clone()];
        assert_eq!(rt.next_child_agent_title(&sequential, false), "Root 3");

        let with_collision = vec![root_group.clone(), main.clone(), root2, nested_child];
        assert_eq!(rt.next_child_agent_title(&with_collision, false), "Root 4");

        let root4 = make_thread(
            ThreadId::new_v7(),
            "Root 4",
            ThreadKind::Agent,
            Some(root_group.id),
        );
        let gapped = vec![root_group.clone(), main.clone(), root4];
        assert_eq!(rt.next_child_agent_title(&gapped, false), "Root 3");

        let root3 = make_thread(
            ThreadId::new_v7(),
            "Root 3",
            ThreadKind::Agent,
            Some(root_group.id),
        );
        let dense_gap = vec![root_group, main, root3];
        assert_eq!(rt.next_child_agent_title(&dense_gap, false), "Root 4");
    }
}
