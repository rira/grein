use std::path::PathBuf;
use std::sync::Arc;

use grein_acp::{AcpSpawnConfig, PermissionPolicyPort, PolicyGate};
use grein_core::model::{Thread, ThreadId};
use grein_core::profiles::{IsolationBackend, ProfilePolicyConfig, DEFAULT_PROFILE_NAME};

use super::super::types::{parse_typed_id, AcpBackendConfig, EngineError};
use super::EngineRuntime;
use crate::bootstrap::policy::{build_profile_runtime_policy, build_runtime_policy};
use crate::bootstrap::profile_runtime::PreparedSpawn;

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

    pub(super) fn prepare_profile_spawn_for_thread(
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

        let (driver_scope_key, prepared) = match cfg.isolation.backend {
            IsolationBackend::Podman => {
                let prepared = self
                    .podman_isolation
                    .prepare_spawn(&cfg, &scope_key, &workspace_dir, base_spawn, &self.state_dir())
                    .map_err(EngineError::Transport)?;
                if prepared.pod_name.is_some() {
                    if let Ok(mut pods) = self.active_pod_scopes.lock() {
                        pods.insert(scope_key.clone());
                    }
                }
                (format!("pod:{scope_key}"), prepared)
            }
            IsolationBackend::Host => {
                let driver_key =
                    if cfg.isolation.isolate_host_config || cfg.name != DEFAULT_PROFILE_NAME {
                        format!("profile:{}", cfg.name)
                    } else {
                        DEFAULT_PROFILE_NAME.to_string()
                    };
                let prepared = self
                    .host_isolation
                    .prepare_spawn(&cfg, &scope_key, &workspace_dir, base_spawn, &self.state_dir())
                    .map_err(EngineError::Transport)?;
                (driver_key, prepared)
            }
        };

        Ok((driver_scope_key, prepared))
    }

    pub(super) fn teardown_pod_scope(&self, scope_key: &str) {
        let should_teardown = self
            .active_pod_scopes
            .lock()
            .map(|mut set| set.remove(scope_key))
            .unwrap_or(false);
        if should_teardown {
            if let Err(err) = self.podman_isolation.teardown_scope(scope_key) {
                tracing::warn!(scope = scope_key, error = %err, "failed to teardown podman scope");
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

        if profile_cfg.name == DEFAULT_PROFILE_NAME && profile_cfg.policy == default_profile_policy
        {
            return self.policy.clone();
        }
        if self.policy.is_none() && profile_cfg.policy == default_profile_policy {
            return None;
        }

        let mode = self.current_policy_mode();
        let cache_key = (profile_cfg.name.clone(), workspace_dir.clone());
        let mut guard = self
            .profile_policy_gates
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if let Some((cached_mode, cached_cfg, gate)) = guard.get(&cache_key) {
            if cached_mode == &mode && cached_cfg == &profile_cfg.policy {
                return Some(Arc::clone(gate) as Arc<dyn PermissionPolicyPort>);
            }
            let updated = build_profile_runtime_policy(&mode, &workspace_dir, &profile_cfg);
            gate.set_policy(updated);
            let gate_arc = Arc::clone(gate);
            guard.insert(
                cache_key,
                (mode, profile_cfg.policy.clone(), Arc::clone(&gate_arc)),
            );
            return Some(gate_arc as Arc<dyn PermissionPolicyPort>);
        }

        let computed = build_profile_runtime_policy(&mode, &workspace_dir, &profile_cfg);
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

    pub(super) fn refresh_policies_for_mode(&self, mode: &str) {
        if let Ok(mut guard) = self.policy_mode.lock() {
            *guard = mode.to_string();
        }
        if let Some(policy_gate) = self.policy.as_ref() {
            policy_gate.set_policy(build_runtime_policy(mode, &self.cwd));
        }
        let mut guard = self
            .profile_policy_gates
            .lock()
            .unwrap_or_else(|p| p.into_inner());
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
