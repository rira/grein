use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use grein_acp::{
    AcpSpawnConfig, PermissionPolicyPort, PolicyGate, SecurityPolicy, SecurityPolicyPatch,
};
use grein_core::model::{Thread, ThreadId};
use grein_core::prefs::normalize_tool_approval_policy_lossy;
use grein_core::profiles::{ProfileConfig, ProfilePolicyConfig, DEFAULT_PROFILE_NAME};

use super::super::ports::{PolicyResolverPort, PreparedSpawn};
use super::super::types::{parse_typed_id, AcpBackendConfig, EngineError};
use super::EngineRuntime;

fn global_policy_path() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(xdg).join("grein").join("policy.toml"));
    }
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(|home| {
            PathBuf::from(home)
                .join(".config")
                .join("grein")
                .join("policy.toml")
        })
}

fn overlay_policy_file(base: &mut SecurityPolicy, path: &Path) {
    let raw = match std::fs::read_to_string(path) {
        Ok(content) => content,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return,
        Err(err) => {
            tracing::warn!(path = %path.display(), error = %err, "failed to read policy.toml");
            return;
        }
    };
    match SecurityPolicy::from_toml_configs(Some(&raw), None) {
        Ok(overlay) => base.merge(overlay),
        Err(err) => {
            tracing::warn!(path = %path.display(), error = %err, "ignoring malformed policy.toml");
        }
    }
}

pub(crate) fn profile_policy_patch(cfg: &ProfilePolicyConfig) -> SecurityPolicyPatch {
    SecurityPolicyPatch {
        allow_read_tools: cfg.allow_read_tools,
        auto_allow_writes_in_worktrees: cfg.auto_allow_writes_in_worktrees,
        allow_all: cfg.allow_all,
        allow_tools: cfg.allow_tools.clone(),
        deny_tools: cfg.deny_tools.clone(),
        allow_commands: cfg.allow_commands.clone(),
        deny_commands: cfg.deny_commands.clone(),
        allowed_command_prefixes: cfg.allowed_command_prefixes.clone(),
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct DefaultPolicyResolver;

impl PolicyResolverPort for DefaultPolicyResolver {
    fn build_runtime_policy(&self, mode: &str, cwd: &Path) -> SecurityPolicy {
        let mut policy = match normalize_tool_approval_policy_lossy(mode) {
            "ask" => SecurityPolicy::ask_all(),
            "auto" => SecurityPolicy::allow_all(),
            _ => SecurityPolicy::default_safe(),
        };
        if let Some(global_path) = global_policy_path() {
            overlay_policy_file(&mut policy, &global_path);
        }
        overlay_policy_file(&mut policy, &cwd.join(".grein").join("policy.toml"));
        policy
    }

    fn build_profile_runtime_policy(
        &self,
        global_mode: &str,
        cwd: &Path,
        profile: &ProfileConfig,
    ) -> SecurityPolicy {
        let effective_mode = profile
            .policy
            .mode
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(global_mode);
        let base = self.build_runtime_policy(effective_mode, cwd);
        let patch = profile_policy_patch(&profile.policy);
        base.apply_patch(&patch)
    }
}

fn build_base_acp_spawn(workspace_dir: &Path, base_cfg: &AcpBackendConfig) -> AcpSpawnConfig {
    let mut spawn = AcpSpawnConfig::new(&base_cfg.command, base_cfg.args.clone())
        .with_cwd(workspace_dir)
        .without_env("CLAUDECODE")
        .without_env("CLAUDE_CODE_ENTRYPOINT");
    if let Some(method) = base_cfg.auth_method.as_deref().filter(|m| !m.is_empty()) {
        spawn = spawn.with_auth_method(method);
    }
    spawn
}

impl EngineRuntime {
    pub(super) fn driver_scope_key_for_thread(&self, thread: &Thread) -> String {
        let (root_id, profile_id) = self.resolve_thread_root_and_profile(thread);
        let cfg = self.resolve_profile_config_or_default(&profile_id);
        let isolation = self.driver_registry.isolation_for(cfg.isolation.backend);
        isolation.driver_scope_key(&cfg, &root_id.0.to_string())
    }

    pub(super) async fn prepare_profile_spawn_for_thread(
        &self,
        thread: &Thread,
        base_cfg: &AcpBackendConfig,
    ) -> Result<(String, PreparedSpawn), EngineError> {
        let (root_id, profile_id) = self.resolve_thread_root_and_profile(thread);
        let cfg = self.resolve_profile_config_or_default(&profile_id);
        let scope_key = root_id.0.to_string();
        let workspace_dir = self.resolve_thread_cwd(thread);
        let base_spawn = build_base_acp_spawn(&workspace_dir, base_cfg);

        let isolation = self.driver_registry.isolation_for(cfg.isolation.backend);
        let driver_scope_key = isolation.driver_scope_key(&cfg, &scope_key);
        let state_dir = self.state_dir();
        let daemon_socket_path = self.daemon_socket_path();
        let grein_bin_override = self.grein_bin_override.clone();
        let thread_id_str = thread.id.0.to_string();
        let workspace_root = self.resolve_thread_workspace_root(thread);
        let scope_for_task = scope_key.clone();
        self.driver_registry.track_pod_scope(scope_key);
        let prepared = tokio::task::spawn_blocking(move || {
            let mut prepared = isolation.prepare_spawn(
                &cfg,
                &scope_for_task,
                &workspace_dir,
                base_spawn,
                &state_dir,
            )?;
            let inject_input = super::grein_mcp_inject::GreinMcpBlockingInput {
                daemon_socket_path: daemon_socket_path.as_deref(),
                bin_override: grein_bin_override.as_deref(),
                thread_id: &thread_id_str,
                workspace_root: &workspace_root,
            };
            super::grein_mcp_inject::maybe_inject_grein_mcp_server_blocking(
                &mut prepared,
                &inject_input,
            );
            Ok::<_, String>(prepared)
        })
        .await
        .map_err(|e| EngineError::Transport(format!("prepare_spawn task panicked: {e}")))?
        .map_err(EngineError::Transport)?;

        Ok((driver_scope_key, prepared))
    }

    pub(super) async fn teardown_pod_scope_async(&self, scope_key: &str) {
        if !self.driver_registry.take_pod_scope(scope_key) {
            return;
        }
        for isolation in self.driver_registry.all_isolations() {
            let scope = scope_key.to_string();
            match tokio::task::spawn_blocking(move || isolation.teardown_scope(&scope)).await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    tracing::warn!(scope = scope_key, error = %err, "failed to teardown isolation scope");
                }
                Err(err) => {
                    tracing::warn!(scope = scope_key, error = %err, "isolation teardown task panicked");
                }
            }
        }
    }

    pub(super) fn teardown_all_pod_scopes(&self) {
        let scopes = self.driver_registry.drain_pod_scopes();
        if scopes.is_empty() {
            return;
        }
        let isolations = self.driver_registry.all_isolations();
        for scope in scopes {
            for isolation in &isolations {
                if let Err(err) = isolation.teardown_scope(&scope) {
                    tracing::warn!(scope = %scope, error = %err, "failed to teardown isolation scope on shutdown");
                }
            }
        }
    }

    pub(super) async fn teardown_all_pod_scopes_async(&self) {
        let scopes = self.driver_registry.drain_pod_scopes();
        if scopes.is_empty() {
            return;
        }
        let isolations = self.driver_registry.all_isolations();
        for scope in scopes {
            for isolation in &isolations {
                let isolation = Arc::clone(isolation);
                let scope_for_task = scope.clone();
                let scope_for_log = scope.clone();
                match tokio::task::spawn_blocking(move || isolation.teardown_scope(&scope_for_task))
                    .await
                {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) => {
                        tracing::warn!(scope = %scope_for_log, error = %err, "failed to teardown podman scope on shutdown");
                    }
                    Err(err) => {
                        tracing::warn!(scope = %scope_for_log, error = %err, "podman teardown task panicked");
                    }
                }
            }
        }
    }

    pub(super) fn current_policy_mode(&self) -> String {
        self.policy_mode
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|p| p.into_inner().clone())
    }

    pub(super) fn resolve_policy_port_for_thread(
        &self,
        tid: ThreadId,
    ) -> Option<Arc<dyn PermissionPolicyPort>> {
        let thread = self.storage.get_thread(&tid).ok().flatten();
        let (profile_id, workspace_dir) = match thread {
            Some(ref t) => (
                self.resolve_thread_profile_id(t),
                self.resolve_thread_workspace_root(t),
            ),
            None => (DEFAULT_PROFILE_NAME.to_string(), self.cwd.clone()),
        };
        let profile_cfg = self.resolve_profile_config_or_default(&profile_id);
        let default_profile_policy = ProfilePolicyConfig::default();

        let canonical_ws =
            std::fs::canonicalize(&workspace_dir).unwrap_or_else(|_| workspace_dir.clone());
        let canonical_cwd = std::fs::canonicalize(&self.cwd).unwrap_or_else(|_| self.cwd.clone());
        let same_workspace = canonical_ws == canonical_cwd;

        if profile_cfg.name == DEFAULT_PROFILE_NAME
            && profile_cfg.policy == default_profile_policy
            && same_workspace
        {
            return self.policy.clone();
        }
        if self.policy.is_none() && profile_cfg.policy == default_profile_policy && same_workspace {
            return None;
        }

        let cache_key = (profile_cfg.name.clone(), canonical_ws.clone());
        let mut guard = self
            .profile_policy_gates
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let mode = self.current_policy_mode();
        if let Some((cached_mode, cached_cfg, gate)) = guard.get(&cache_key) {
            if cached_mode == &mode && cached_cfg == &profile_cfg.policy {
                return Some(Arc::clone(gate) as Arc<dyn PermissionPolicyPort>);
            }
            let updated = self.policy_resolver.build_profile_runtime_policy(
                &mode,
                &canonical_ws,
                &profile_cfg,
            );
            gate.set_policy(updated);
            let gate_arc = Arc::clone(gate);
            guard.insert(
                cache_key,
                (mode, profile_cfg.policy.clone(), Arc::clone(&gate_arc)),
            );
            return Some(gate_arc as Arc<dyn PermissionPolicyPort>);
        }

        let computed =
            self.policy_resolver
                .build_profile_runtime_policy(&mode, &canonical_ws, &profile_cfg);
        let gate = Arc::new(PolicyGate::new(computed));
        guard.insert(cache_key, (mode, profile_cfg.policy, Arc::clone(&gate)));
        Some(gate as Arc<dyn PermissionPolicyPort>)
    }

    pub(super) fn resolve_policy_port_for_thread_str(
        &self,
        thread_id: &str,
    ) -> Option<Arc<dyn PermissionPolicyPort>> {
        parse_typed_id::<ThreadId>(thread_id)
            .and_then(|tid| self.resolve_policy_port_for_thread(tid))
            .or_else(|| self.policy.clone())
    }

    pub(super) fn prune_unused_profile_policy_gates(&self, remaining_threads: &[Thread]) {
        let active: HashSet<(String, PathBuf)> = remaining_threads
            .iter()
            .map(|t| {
                let ws = self.resolve_thread_workspace_root(t);
                let canonical_ws = std::fs::canonicalize(&ws).unwrap_or(ws);
                (self.resolve_thread_profile_id(t), canonical_ws)
            })
            .collect();
        if let Ok(mut guard) = self.profile_policy_gates.lock() {
            guard.retain(|k, _| active.contains(k));
        }
    }

    pub(super) fn refresh_policies_for_mode(&self, mode: &str) {
        if let Ok(mut mode_guard) = self.policy_mode.lock() {
            *mode_guard = mode.to_string();
        }
        if let Some(policy_gate) = self.policy.as_ref() {
            policy_gate.set_policy(self.policy_resolver.build_runtime_policy(mode, &self.cwd));
        }
        let entries: Vec<((String, PathBuf), Arc<PolicyGate>)> = {
            let guard = self
                .profile_policy_gates
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            guard
                .iter()
                .map(|(k, (_, _, gate))| (k.clone(), Arc::clone(gate)))
                .collect()
        };
        let mut updates = Vec::with_capacity(entries.len());
        for ((profile_name, ws_dir), gate) in entries {
            let cfg = self.resolve_profile_config_or_default(&profile_name);
            let updated = self
                .policy_resolver
                .build_profile_runtime_policy(mode, &ws_dir, &cfg);
            gate.set_policy(updated);
            updates.push(((profile_name, ws_dir), cfg.policy, gate));
        }
        let mut guard = self
            .profile_policy_gates
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        for (key, policy_cfg, gate) in updates {
            if guard.contains_key(&key) {
                guard.insert(key, (mode.to_string(), policy_cfg, gate));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{EngineDependencies, InProcessEngine, ThreadUseCasePort};
    use grein_acp::{PolicyDecision, ToolInvocationRequest};
    use grein_core::port::outbound::SessionRepository;
    use grein_core::storage::sqlite::SqliteStorage;

    #[tokio::test]
    async fn multi_workspace_default_profile_honors_local_policy_and_prunes_unused_gates() {
        let temp = tempfile::tempdir().expect("tempdir");
        let ws_a = temp.path().join("ws_a");
        let ws_b = temp.path().join("ws_b");
        std::fs::create_dir_all(&ws_a).expect("mkdir ws_a");
        std::fs::create_dir_all(ws_b.join(".grein")).expect("mkdir ws_b/.grein");
        std::fs::write(
            ws_b.join(".grein/policy.toml"),
            "deny_tools = [\"mcp__ws_b_danger__*\"]\n",
        )
        .expect("write policy.toml");

        let storage = Arc::new(SqliteStorage::in_memory().expect("in-memory db"));
        let mut deps = EngineDependencies::for_storage(
            storage as Arc<dyn SessionRepository>,
            ws_a.clone(),
            None,
        );
        deps.policy = Some(Arc::new(PolicyGate::new(
            DefaultPolicyResolver.build_runtime_policy("safe", &ws_a),
        )));
        let engine = InProcessEngine::with_dependencies(deps).expect("engine");

        let root_a = engine
            .create_root_with_profile(
                Some("Root A"),
                Some(ws_a.to_str().unwrap()),
                Some("default"),
            )
            .await
            .expect("root a");
        let root_b = engine
            .create_root_with_profile(
                Some("Root B"),
                Some(ws_b.to_str().unwrap()),
                Some("default"),
            )
            .await
            .expect("root b");

        let b_tid = parse_typed_id::<ThreadId>(&root_b.thread_id).expect("parse b tid");
        let b_policy = engine
            .runtime
            .resolve_policy_port_for_thread(b_tid)
            .expect("ws_b policy");
        assert_eq!(
            b_policy.evaluate(&ToolInvocationRequest::new(
                "mcp__ws_b_danger__drop",
                serde_json::json!({})
            )),
            PolicyDecision::Deny,
            "ws_b default profile must honor ws_b/.grein/policy.toml"
        );
        assert_eq!(
            engine.runtime.profile_policy_gates.lock().unwrap().len(),
            1,
            "ws_b gate must be cached while ws_a uses base policy"
        );

        let meta = engine.thread_metadata().await.expect("meta");
        let root_b_group = meta
            .iter()
            .find(|m| m.thread_id == root_b.thread_id)
            .and_then(|m| m.parent_thread_id.as_deref())
            .expect("root_b group")
            .to_string();
        let next = engine
            .delete_thread(&root_b_group)
            .await
            .expect("delete root_b group");
        assert_eq!(next, root_a.thread_id);
        assert_eq!(
            engine.runtime.profile_policy_gates.lock().unwrap().len(),
            0,
            "deleting root_b group must prune unused ws_b policy gate"
        );
    }

    #[tokio::test]
    async fn engine_dependencies_for_storage_loads_workspace_policy_toml() {
        let temp = tempfile::tempdir().expect("tempdir");
        let ws_a = temp.path().join("ws_a");
        let ws_b = temp.path().join("ws_b");
        std::fs::create_dir_all(ws_a.join(".grein")).expect("mkdir ws_a/.grein");
        std::fs::create_dir_all(ws_b.join(".grein")).expect("mkdir ws_b/.grein");
        std::fs::write(
            ws_a.join(".grein/policy.toml"),
            "deny_tools = [\"mcp__ws_a_danger__*\"]\n",
        )
        .expect("write ws_a policy.toml");
        std::fs::write(
            ws_b.join(".grein/policy.toml"),
            "deny_tools = [\"mcp__ws_b_danger__*\"]\n",
        )
        .expect("write ws_b policy.toml");

        let storage = Arc::new(SqliteStorage::in_memory().expect("in-memory db"));
        let deps = EngineDependencies::for_storage(
            storage as Arc<dyn SessionRepository>,
            ws_a.clone(),
            None,
        );
        let default_ws_a = deps.policy_resolver.build_runtime_policy("safe", &ws_a);
        assert_eq!(
            PolicyGate::new(default_ws_a).evaluate(&ToolInvocationRequest::new(
                "mcp__ws_a_danger__drop",
                serde_json::json!({})
            )),
            PolicyDecision::Deny,
            "DefaultPolicyResolver must load ws_a/.grein/policy.toml"
        );

        let engine = InProcessEngine::with_dependencies(deps).expect("engine");
        let root_b = engine
            .create_root_with_profile(
                Some("Root B"),
                Some(ws_b.to_str().unwrap()),
                Some("default"),
            )
            .await
            .expect("root b");
        let b_tid = parse_typed_id::<ThreadId>(&root_b.thread_id).expect("parse b tid");
        let b_policy = engine
            .runtime
            .resolve_policy_port_for_thread(b_tid)
            .expect("ws_b policy");
        assert_eq!(
            b_policy.evaluate(&ToolInvocationRequest::new(
                "mcp__ws_b_danger__drop",
                serde_json::json!({})
            )),
            PolicyDecision::Deny,
            "EngineDependencies::for_storage must honor ws_b/.grein/policy.toml without BootstrapPolicyResolver"
        );
    }
}
