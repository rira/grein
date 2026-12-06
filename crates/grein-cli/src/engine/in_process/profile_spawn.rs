use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use grein_acp::{AcpSpawnConfig, PermissionPolicyPort, PolicyGate};
use grein_core::model::{Thread, ThreadId};
use grein_core::profiles::{IsolationBackend, ProfilePolicyConfig, DEFAULT_PROFILE_NAME};

use super::super::ports::PreparedSpawn;
use super::super::types::{parse_typed_id, AcpBackendConfig, EngineError};
use super::EngineRuntime;
use crate::bootstrap::policy::{build_profile_runtime_policy, build_runtime_policy};

impl EngineRuntime {
    pub(super) fn driver_scope_key_for_thread(&self, thread: &Thread) -> String {
        let (root_id, profile_id) = self.resolve_thread_root_and_profile(thread);
        let cfg = self.resolve_profile_config_or_default(&profile_id);
        match cfg.isolation.backend {
            IsolationBackend::Podman => format!("pod:{}", root_id.0),
            IsolationBackend::Host => {
                if cfg.isolation.isolate_host_config || cfg.name != DEFAULT_PROFILE_NAME {
                    format!("profile:{}", cfg.name)
                } else {
                    DEFAULT_PROFILE_NAME.to_string()
                }
            }
        }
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

        let mut base_spawn = AcpSpawnConfig::new(&base_cfg.command, base_cfg.args.clone())
            .with_cwd(&workspace_dir)
            .without_env("CLAUDECODE")
            .without_env("CLAUDE_CODE_ENTRYPOINT");
        if let Some(method) = base_cfg.auth_method.as_deref().filter(|m| !m.is_empty()) {
            base_spawn = base_spawn.with_auth_method(method);
        }

        let (driver_scope_key, isolation, track_pod) = match cfg.isolation.backend {
            IsolationBackend::Podman => (
                format!("pod:{scope_key}"),
                Arc::clone(&self.podman_isolation),
                true,
            ),
            IsolationBackend::Host => {
                let driver_key =
                    if cfg.isolation.isolate_host_config || cfg.name != DEFAULT_PROFILE_NAME {
                        format!("profile:{}", cfg.name)
                    } else {
                        DEFAULT_PROFILE_NAME.to_string()
                    };
                (driver_key, Arc::clone(&self.host_isolation), false)
            }
        };

        let state_dir = self.state_dir();
        let scope_for_task = scope_key.clone();
        let prepared = tokio::task::spawn_blocking(move || {
            isolation.prepare_spawn(&cfg, &scope_for_task, &workspace_dir, base_spawn, &state_dir)
        })
        .await
        .map_err(|e| EngineError::Transport(format!("prepare_spawn task panicked: {e}")))?
        .map_err(EngineError::Transport)?;

        if track_pod && prepared.pod_name.is_some() {
            if let Ok(mut pods) = self.active_pod_scopes.lock() {
                pods.insert(scope_key);
            }
        }

        Ok((driver_scope_key, prepared))
    }

    pub(super) async fn teardown_pod_scope_async(&self, scope_key: &str) {
        let should_teardown = self
            .active_pod_scopes
            .lock()
            .map(|mut set| set.remove(scope_key))
            .unwrap_or(false);
        if should_teardown {
            let isolation = Arc::clone(&self.podman_isolation);
            let scope = scope_key.to_string();
            match tokio::task::spawn_blocking(move || isolation.teardown_scope(&scope)).await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    tracing::warn!(scope = scope_key, error = %err, "failed to teardown podman scope");
                }
                Err(err) => {
                    tracing::warn!(scope = scope_key, error = %err, "podman teardown task panicked");
                }
            }
        }
    }

    pub(super) fn teardown_all_pod_scopes(&self) {
        let scopes: Vec<String> = self
            .active_pod_scopes
            .lock()
            .map(|mut set| set.drain().collect())
            .unwrap_or_default();
        for scope in scopes {
            if let Err(err) = self.podman_isolation.teardown_scope(&scope) {
                tracing::warn!(scope = %scope, error = %err, "failed to teardown podman scope on shutdown");
            }
        }
    }

    pub(super) async fn teardown_all_pod_scopes_async(&self) {
        let scopes: Vec<String> = self
            .active_pod_scopes
            .lock()
            .map(|mut set| set.drain().collect())
            .unwrap_or_default();
        for scope in scopes {
            let isolation = Arc::clone(&self.podman_isolation);
            let scope_for_log = scope.clone();
            match tokio::task::spawn_blocking(move || isolation.teardown_scope(&scope)).await {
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
            let updated = build_profile_runtime_policy(&mode, &canonical_ws, &profile_cfg);
            gate.set_policy(updated);
            let gate_arc = Arc::clone(gate);
            guard.insert(
                cache_key,
                (mode, profile_cfg.policy.clone(), Arc::clone(&gate_arc)),
            );
            return Some(gate_arc as Arc<dyn PermissionPolicyPort>);
        }

        let computed = build_profile_runtime_policy(&mode, &canonical_ws, &profile_cfg);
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
        let mut guard = self
            .profile_policy_gates
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if let Ok(mut mode_guard) = self.policy_mode.lock() {
            *mode_guard = mode.to_string();
        }
        if let Some(policy_gate) = self.policy.as_ref() {
            policy_gate.set_policy(build_runtime_policy(mode, &self.cwd));
        }
        let entries: Vec<((String, PathBuf), Arc<PolicyGate>)> = guard
            .iter()
            .map(|(k, (_, _, gate))| (k.clone(), Arc::clone(gate)))
            .collect();
        for ((profile_name, ws_dir), gate) in entries {
            let cfg = self.resolve_profile_config_or_default(&profile_name);
            let updated = build_profile_runtime_policy(mode, &ws_dir, &cfg);
            gate.set_policy(updated);
            guard.insert((profile_name, ws_dir), (mode.to_string(), cfg.policy, gate));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{EngineDependencies, InProcessEngine};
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
        deps.policy = Some(Arc::new(PolicyGate::new(build_runtime_policy("safe", &ws_a))));
        let engine = InProcessEngine::with_dependencies(deps).expect("engine");

        let root_a = engine
            .create_root_with_profile(Some("Root A"), Some(ws_a.to_str().unwrap()), Some("default"))
            .await
            .expect("root a");
        let root_b = engine
            .create_root_with_profile(Some("Root B"), Some(ws_b.to_str().unwrap()), Some("default"))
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
        let next = engine.delete_thread(&root_b_group).await.expect("delete root_b group");
        assert_eq!(next, root_a.thread_id);
        assert_eq!(
            engine.runtime.profile_policy_gates.lock().unwrap().len(),
            0,
            "deleting root_b group must prune unused ws_b policy gate"
        );
    }
}
