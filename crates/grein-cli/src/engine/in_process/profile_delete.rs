use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use grein_core::model::{AuthorRole, ConversationNode, NodeId, Thread, ThreadId, ThreadKind};
use grein_core::port::dto::{EngineStreamEvent, HydratedThread};

use super::super::types::{
    parse_typed_id, storage_err, thread_to_summary, EngineError, INTERNAL_ROOT_CONTENT,
};
use super::thread_service::ThreadService;
use super::{EngineRuntime, SessionListenerCmd};

impl ThreadService {
    async fn pre_cancel_threads_for_delete(&self, lock_ids: &[String]) {
        let mut join_set = tokio::task::JoinSet::new();
        for id in lock_ids {
            let runtime = Arc::clone(&self.runtime);
            let thread_id = id.clone();
            join_set.spawn(async move {
                runtime.turn_queues.clear_for_thread(&thread_id);
                let _ = runtime.startup_cancels.trigger(&thread_id);
                let (session_info, drained_perms, listener_cmd_tx) = {
                    let Ok(mut state) = runtime.lock() else {
                        return;
                    };
                    let session_info = state.active_acp_sessions.get(&thread_id).map(|s| {
                        (
                            s.session_id.clone(),
                            s.provider_id.clone(),
                            s.driver_scope_key.clone(),
                            s.cmd_tx.clone(),
                        )
                    });
                    let sid_opt = session_info.as_ref().map(|(sid, _, _, _)| sid.clone());
                    let cmd_tx = session_info.as_ref().map(|(_, _, _, tx)| tx.clone());
                    let keys: Vec<String> = state
                        .pending_permissions
                        .iter()
                        .filter(|(_, rec)| {
                            rec.thread_id == thread_id
                                || sid_opt.as_deref() == Some(rec.session_id.as_str())
                        })
                        .map(|(k, _)| k.clone())
                        .collect();
                    let mut drained = Vec::with_capacity(keys.len());
                    for k in keys {
                        if let Some(rec) = state.pending_permissions.remove(&k) {
                            drained.push(rec);
                        }
                    }
                    EngineRuntime::prune_pending_permissions_locked(
                        &mut state,
                        Some(&thread_id),
                        sid_opt.as_deref(),
                    );
                    (
                        session_info.map(|(sid, pid, scope, _)| (sid, pid, scope)),
                        drained,
                        cmd_tx,
                    )
                };
                let in_flight = runtime.in_flight_turns.get(&thread_id);
                if session_info.is_some() || in_flight.is_some() {
                    runtime.span_collector.on_cancel_requested(&thread_id);
                }
                for rec in drained_perms {
                    let _ = tokio::time::timeout(
                        Duration::from_millis(500),
                        rec.driver.respond_permission(rec.json_rpc_id, None),
                    )
                    .await;
                }
                if session_info.is_none() && in_flight.is_none() && listener_cmd_tx.is_none() {
                    return;
                }
                let grace = runtime.in_flight_turns.grace_timeout();
                if let Some((sid, provider_id, driver_scope_key)) = session_info {
                    if let Some(provider) = runtime.driver_registry.get(&provider_id) {
                        let _ = tokio::time::timeout(
                            grace,
                            provider.cancel_session(&driver_scope_key, &sid),
                        )
                        .await;
                    }
                }
                if let Some(mut handle) = in_flight {
                    if !*handle.done_watch.borrow()
                        && tokio::time::timeout(grace, handle.done_watch.wait_for(|done| *done))
                            .await
                            .is_err()
                    {
                        let _ = handle.force_abort_tx.send(true);
                        let _ = tokio::time::timeout(
                            Duration::from_secs(1),
                            handle.done_watch.wait_for(|done| *done),
                        )
                        .await;
                    }
                } else if let Some(tx) = listener_cmd_tx {
                    let _ = tx.send(SessionListenerCmd::CancelUnsolicited);
                }
            });
        }
        while join_set.join_next().await.is_some() {}
    }

    fn seed_fresh_default_thread(
        &self,
        remaining: &[Thread],
    ) -> Result<(Option<Thread>, Thread), EngineError> {
        let (canonical_cwd, target_root, _, _) = self.runtime.resolve_canonical_dir_input(None)?;
        let default_profile = self.runtime.default_profile_name();
        let (group, group_created) = self.runtime.ensure_profile_root_group(
            &canonical_cwd,
            &target_root,
            &default_profile,
        )?;
        let profile_cfg = self
            .runtime
            .resolve_profile_config_or_default(&default_profile);
        let resolved_provider = match self
            .runtime
            .resolve_default_provider_for_profile(&profile_cfg, None)
        {
            Ok(p) => p,
            Err(err) => {
                if group_created {
                    let _ = self.runtime.storage.delete_thread(&group.id);
                }
                return Err(err);
            }
        };
        let root_node = ConversationNode::new(
            NodeId::new(),
            None::<NodeId>,
            AuthorRole::System,
            INTERNAL_ROOT_CONTENT.to_string(),
        );
        if let Err(err) = self
            .runtime
            .storage
            .insert_node(&root_node)
            .map_err(storage_err)
        {
            if group_created {
                let _ = self.runtime.storage.delete_thread(&group.id);
            }
            return Err(err);
        }
        let title = self.runtime.next_child_agent_title(remaining, true);
        let agent = match self.runtime.insert_new_thread_with_anchor_and_profile(
            root_node.id,
            title,
            None,
            Some(group.id),
            ThreadKind::Agent,
            None,
            resolved_provider,
            group.workspace_root.clone(),
            group.profile_id.clone(),
        ) {
            Ok(created) => created,
            Err(err) => {
                if group_created {
                    let _ = self.runtime.storage.delete_thread(&group.id);
                }
                return Err(err);
            }
        };
        if let Ok(mut state) = self.runtime.lock() {
            state.last_node = Some(root_node.id);
        }
        Ok((group_created.then_some(group), agent))
    }

    pub(super) async fn delete_thread_profile_aware(
        &self,
        thread_id: &str,
    ) -> Result<String, EngineError> {
        let tid: ThreadId = parse_typed_id(thread_id)
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
        let canonical_id = tid.0.to_string();

        let classify = |list: &[Thread]| -> Result<(Thread, bool, bool, HashSet<ThreadId>), EngineError> {
            let target = list
                .iter()
                .find(|t| t.id == tid)
                .cloned()
                .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
            let known_ids: HashSet<ThreadId> = list.iter().map(|t| t.id).collect();
            let is_group_cascade = target.kind == ThreadKind::Group;
            let is_profile_root = target.kind == ThreadKind::Group
                && target
                    .parent_thread_id
                    .filter(|pid| *pid != target.id && known_ids.contains(pid))
                    .is_none();
            let descendants = if is_group_cascade {
                self.runtime.collect_descendant_ids(list, tid)
            } else {
                HashSet::new()
            };
            Ok((target, is_group_cascade, is_profile_root, descendants))
        };

        let (
            _turn_guards,
            _pause_guard,
            threads,
            deleted_thread,
            is_group_cascade,
            is_profile_root,
            descendants,
        ) = loop {
            let initial_threads = self.runtime.storage.list_threads().map_err(storage_err)?;
            let (initial_target, initial_is_group, initial_is_root, initial_descendants) =
                classify(&initial_threads)?;
            let initial_remaining = initial_threads
                .iter()
                .filter(|t| {
                    t.kind != ThreadKind::Group && t.id != tid && !initial_descendants.contains(&t.id)
                })
                .count();
            if initial_remaining == 0 && initial_target.kind != ThreadKind::Group {
                return Err(EngineError::InvalidParams("cannot delete the only thread".to_string()));
            }
            let mut lock_ids: Vec<String> = initial_descendants
                .iter()
                .map(|id| id.0.to_string())
                .collect();
            lock_ids.push(canonical_id.clone());
            lock_ids.sort();
            lock_ids.dedup();

            let pause_guard =
                super::turn_queue::TurnQueueRegistry::pause_for_delete(&self.runtime, &lock_ids);
            self.pre_cancel_threads_for_delete(&lock_ids).await;

            let mut guards = Vec::with_capacity(lock_ids.len());
            for id in &lock_ids {
                guards.push(self.runtime.acquire_thread_turn_lock(id).await?);
            }

            let fresh_threads = self.runtime.storage.list_threads().map_err(storage_err)?;
            let (fresh_target, fresh_is_group, fresh_is_root, fresh_descendants) =
                classify(&fresh_threads)?;
            if fresh_descendants == initial_descendants
                && fresh_is_root == initial_is_root
                && fresh_is_group == initial_is_group
            {
                break (
                    guards,
                    pause_guard,
                    fresh_threads,
                    fresh_target,
                    fresh_is_group,
                    fresh_is_root,
                    fresh_descendants,
                );
            }
        };

        let remaining_non_group = threads
            .iter()
            .filter(|t| {
                t.kind != ThreadKind::Group && t.id != tid && !descendants.contains(&t.id)
            })
            .count();
        let need_reseed = remaining_non_group == 0;
        if need_reseed && deleted_thread.kind != ThreadKind::Group {
            return Err(EngineError::InvalidParams(
                "cannot delete the only thread".to_string(),
            ));
        }

        let known_ids: HashSet<ThreadId> = threads.iter().map(|t| t.id).collect();
        let parent_thread_id = deleted_thread
            .parent_thread_id
            .filter(|pid| *pid != deleted_thread.id && known_ids.contains(pid))
            .map(|pid| pid.0.to_string());

        let mut delete_order: Vec<Thread> = threads
            .iter()
            .filter(|t| descendants.contains(&t.id))
            .cloned()
            .collect();
        delete_order.reverse();
        delete_order.push(deleted_thread.clone());

        let mut sessions_to_close = Vec::new();
        for victim in &delete_order {
            let victim_id_str = victim.id.0.to_string();
            self.runtime.turn_queues.clear_for_thread(&victim_id_str);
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
            if let Ok(mut track) = self.runtime.pty_cwd_track.lock() {
                track.remove(&victim_id_str);
            }
            if let Some(pty_session) = removed_pty {
                drop(tokio::task::spawn_blocking(move || drop(pty_session)));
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
            if let Some(sess) = removed_session {
                sessions_to_close.push(sess);
            }
        }

        let mut close_set = tokio::task::JoinSet::new();
        for (session_id, driver_gen, provider_id, driver_scope_key) in sessions_to_close {
            if let Some(provider) = self.runtime.driver_registry.get(&provider_id).cloned() {
                close_set.spawn(async move {
                    provider
                        .close_session_if_running(&driver_scope_key, &session_id, driver_gen)
                        .await;
                });
            }
        }
        tokio::join!(
            async {
                while close_set.join_next().await.is_some() {}
            },
            self.runtime.cleanup_threads_snapshots_on_delete(&delete_order),
        );

        for victim in &delete_order {
            let victim_id_str = victim.id.0.to_string();
            if !is_group_cascade {
                let reparent_target = victim
                    .parent_thread_id
                    .as_ref()
                    .filter(|pid| **pid != victim.id && known_ids.contains(*pid));
                self.runtime
                    .storage
                    .reparent_child_threads(&victim.id, reparent_target)
                    .map_err(storage_err)?;
            }
            self.runtime
                .storage
                .delete_thread(&victim.id)
                .map_err(storage_err)?;
            self.runtime.turn_queues.remove_thread(&victim_id_str);
            self.runtime.thread_locks.remove(&victim_id_str);
        }

        if is_profile_root {
            let pod_scope_key = format!("pod:{canonical_id}");
            self.runtime
                .driver_registry
                .shutdown_drivers_for_scope(&pod_scope_key)
                .await;
            self.runtime.teardown_pod_scope_async(&canonical_id).await;
        }

        let remaining = self.runtime.storage.list_threads().map_err(storage_err)?;
        self.runtime.prune_unused_profile_policy_gates(&remaining);

        let (seeded_group, seeded_agent, next_active_thread_id) = if need_reseed {
            let (group_opt, agent) = match self.seed_fresh_default_thread(&remaining) {
                Ok(pair) => pair,
                Err(err) => {
                    for victim in &delete_order {
                        self.runtime.emit_tui(EngineStreamEvent::ThreadDeleted {
                            thread_id: victim.id.0.to_string(),
                            next_active_thread_id: String::new(),
                        });
                    }
                    self.runtime.emit_tui(EngineStreamEvent::ThreadMetadataUpdated { meta: vec![] });
                    return Err(err);
                }
            };
            let next_id = agent.id.0.to_string();
            (group_opt, Some(agent), next_id)
        } else {
            if let Ok(mut state) = self.runtime.lock() {
                state.last_node = remaining.first().map(|t| t.active_leaf_id);
            }
            let next_id = parent_thread_id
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
            (None, None, next_id)
        };

        let meta_after = self.runtime.compute_thread_metadata_async().await?;
        if let Some(ref group) = seeded_group {
            self.runtime.emit_group_created(group);
        }
        if let Some(ref agent) = seeded_agent {
            let summary = thread_to_summary(agent, true);
            self.runtime.emit_tui(EngineStreamEvent::ThreadCreated {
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
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use async_trait::async_trait;
    use grein_acp::{
        AcpInitializeResult, AcpPermissionOption, AcpSessionCapabilities, AcpSessionInfo,
        AcpSpawnConfig, AgentDriver, AgentDriverError, AgentDriverFactory, DriverEvent,
    };
    use grein_core::model::{
        AnchorId, AuthorRole, ConversationNode, Thread, ThreadId, ThreadKind, ThreadStatus,
    };
    use grein_core::port::dto::{AgentSlashCommand, EngineStreamEvent};
    use grein_core::storage::sqlite::SqliteStorage;
    use serde_json::json;
    use tokio::sync::{mpsc, Notify};
    use tokio::time::timeout;

    use super::super::super::ports::{AgentTurnPort, ThreadUseCasePort};
    use super::super::super::types::{parse_typed_id, EngineError, RegisteredAgentProvider};
    use super::super::{EngineDependencies, InProcessEngine};
    use crate::skills_discovery::AgentCommandDiscoveryPort;
    use crate::subagent_watch::NoopSubagentObserver;

    struct CountingDiscovery {
        calls: AtomicUsize,
    }

    impl AgentCommandDiscoveryPort for CountingDiscovery {
        fn discover_commands(
            &self,
            _provider_hint: Option<&str>,
            _workspace_cwd: Option<&Path>,
        ) -> Vec<AgentSlashCommand> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            vec![AgentSlashCommand {
                name: "local-skill".to_string(),
                description: "[skill] Test skill".to_string(),
                arg_hint: None,
            }]
        }
    }

    struct DeleteStubDriver {
        running: AtomicBool,
        subscribers: Mutex<HashMap<String, Vec<mpsc::UnboundedSender<DriverEvent>>>>,
        next_session: AtomicUsize,
        prompt_entered: Arc<Notify>,
        perm_responses: Mutex<Vec<Option<String>>>,
        hang_with_permission: bool,
    }

    impl DeleteStubDriver {
        fn new(hang_with_permission: bool) -> Self {
            Self {
                running: AtomicBool::new(true),
                subscribers: Mutex::new(HashMap::new()),
                next_session: AtomicUsize::new(1),
                prompt_entered: Arc::new(Notify::new()),
                perm_responses: Mutex::new(Vec::new()),
                hang_with_permission,
            }
        }

        fn emit(&self, session_id: &str, ev: DriverEvent) {
            if let Some(list) = self.subscribers.lock().unwrap().get(session_id) {
                for tx in list {
                    let _ = tx.send(ev.clone());
                }
            }
        }
    }

    #[async_trait]
    impl AgentDriver for DeleteStubDriver {
        fn is_running(&self) -> bool {
            self.running.load(Ordering::SeqCst)
        }

        async fn initialize(&self) -> Result<AcpInitializeResult, AgentDriverError> {
            Ok(AcpInitializeResult {
                protocol_version: 1,
                agent_name: Some("delete-stub".into()),
                agent_version: Some("1.0".into()),
                supports_system_prompt_append: true,
                supports_image_prompts: false,
                load_session: false,
                session_capabilities: AcpSessionCapabilities::default(),
                mcp_capabilities: None,
                auth_method_ids: Vec::new(),
            })
        }

        async fn authenticate(&self, _method_id: &str) -> Result<(), AgentDriverError> {
            Ok(())
        }

        async fn new_session(
            &self,
            _cwd: &Path,
            _system_prompt_append: Option<&str>,
        ) -> Result<AcpSessionInfo, AgentDriverError> {
            let seq = self.next_session.fetch_add(1, Ordering::SeqCst);
            Ok(AcpSessionInfo {
                session_id: format!("del-sess-{seq}"),
                ..AcpSessionInfo::default()
            })
        }

        async fn send_prompt(
            &self,
            session_id: &str,
            _prompt: &str,
        ) -> Result<mpsc::UnboundedReceiver<DriverEvent>, AgentDriverError> {
            Ok(self.subscribe_session(session_id))
        }

        async fn respond_permission(
            &self,
            _request_id: serde_json::Value,
            option_id: Option<&str>,
        ) -> Result<(), AgentDriverError> {
            self.perm_responses
                .lock()
                .unwrap()
                .push(option_id.map(str::to_string));
            Ok(())
        }

        async fn cancel_session(&self, _session_id: &str) -> Result<(), AgentDriverError> {
            Ok(())
        }

        async fn close_session(&self, session_id: &str) -> Result<(), AgentDriverError> {
            self.subscribers.lock().unwrap().remove(session_id);
            Ok(())
        }

        fn subscribe_session(&self, session_id: &str) -> mpsc::UnboundedReceiver<DriverEvent> {
            let (tx, rx) = mpsc::unbounded_channel();
            self.subscribers
                .lock()
                .unwrap()
                .entry(session_id.to_string())
                .or_default()
                .push(tx);
            rx
        }

        async fn submit_prompt(&self, session_id: &str, _prompt: &str) -> Result<(), AgentDriverError> {
            self.prompt_entered.notify_waiters();
            if self.hang_with_permission {
                self.emit(
                    session_id,
                    DriverEvent::PermissionRequested {
                        session_id: session_id.to_string(),
                        request_id: json!("del-perm-1"),
                        tool_call_id: "tc-del-1".into(),
                        tool_name: "run_command".into(),
                        title: "Run".into(),
                        args: json!({"command": "sleep 60"}),
                        kind: None,
                        claude_tool_name: None,
                        options: vec![AcpPermissionOption {
                            option_id: "allow_once".into(),
                            name: "Allow".into(),
                            kind: "allow_once".into(),
                        }],
                    },
                );
                std::future::pending::<()>().await;
                unreachable!();
            }
            self.emit(
                session_id,
                DriverEvent::StreamChunk {
                    session_id: session_id.to_string(),
                    text: "ok".into(),
                    parent_tool_use_id: None,
                },
            );
            self.emit(
                session_id,
                DriverEvent::PromptCompleted {
                    session_id: session_id.to_string(),
                    stop_reason: "end_turn".into(),
                    usage: None,
                },
            );
            Ok(())
        }

        async fn shutdown(&self) -> Result<(), AgentDriverError> {
            self.running.store(false, Ordering::SeqCst);
            Ok(())
        }
    }

    struct DeleteStubFactory {
        driver: Arc<DeleteStubDriver>,
    }

    #[async_trait]
    impl AgentDriverFactory for DeleteStubFactory {
        async fn spawn(&self, _cfg: &AcpSpawnConfig) -> Result<Arc<dyn AgentDriver>, AgentDriverError> {
            Ok(Arc::clone(&self.driver) as Arc<dyn AgentDriver>)
        }
    }

    fn build_engine_with_stub(
        temp_dir: &Path,
        driver: Arc<DeleteStubDriver>,
        discovery: Option<Arc<dyn AgentCommandDiscoveryPort>>,
    ) -> Arc<InProcessEngine> {
        let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory"));
        let provider = RegisteredAgentProvider {
            id: "del-stub".into(),
            plugin_id: "agent.del-stub".into(),
            display_name: "DelStub".into(),
            kind: "acp".into(),
            available: true,
            executable: Some("/bin/del-stub".into()),
            args: Vec::new(),
            auth_method: None,
            install_hint: None,
            driver_factory: Arc::new(DeleteStubFactory { driver }),
            subagent_observer: Arc::new(NoopSubagentObserver::new()),
            quota_provider: None,
        };
        let mut deps = EngineDependencies::for_storage(storage, temp_dir.to_path_buf(), None);
        deps.providers = vec![provider];
        deps.command_discovery = discovery;
        Arc::new(InProcessEngine::with_dependencies(deps).expect("engine"))
    }

    #[tokio::test]
    async fn delete_nested_group_cascades_all_descendants_and_preserves_siblings() {
        let engine = InProcessEngine::in_memory().expect("in_memory");
        let main = engine.ensure_main_thread().await.expect("main");
        let main_tid = parse_typed_id::<ThreadId>(&main.thread_id).expect("main_tid");
        let root_group_id = engine
            .runtime
            .storage
            .get_thread(&main_tid)
            .unwrap()
            .unwrap()
            .parent_thread_id
            .expect("root group")
            .0
            .to_string();

        let nested = engine
            .create_group(Some("Nested"), Some(&root_group_id))
            .await
            .expect("nested group");
        let child = engine
            .create_agent_thread(Some("Child"), None, Some(&nested.thread_id), None)
            .await
            .expect("child agent");
        let grandchild = engine
            .create_group(Some("Deep"), Some(&nested.thread_id))
            .await
            .expect("deep group");
        let deep_child = engine
            .create_agent_thread(Some("DeepChild"), None, Some(&grandchild.thread_id), None)
            .await
            .expect("deep child");

        let next_active = engine
            .delete_thread(&nested.thread_id)
            .await
            .expect("cascade delete nested group");
        assert_eq!(next_active, main.thread_id);

        let remaining_ids: Vec<String> = engine
            .list_threads()
            .await
            .expect("list_threads")
            .into_iter()
            .map(|t| t.thread_id)
            .collect();
        assert!(remaining_ids.contains(&root_group_id));
        assert!(remaining_ids.contains(&main.thread_id));
        assert!(!remaining_ids.contains(&nested.thread_id));
        assert!(!remaining_ids.contains(&child.thread_id));
        assert!(!remaining_ids.contains(&grandchild.thread_id));
        assert!(!remaining_ids.contains(&deep_child.thread_id));
    }

    #[tokio::test]
    async fn delete_sole_root_group_auto_seeds_fresh_thread_without_leaking_history() {
        let engine = InProcessEngine::in_memory().expect("in_memory");
        let main = engine.ensure_main_thread().await.expect("main");
        let main_tid = parse_typed_id::<ThreadId>(&main.thread_id).expect("main_tid");
        let main_row = engine
            .runtime
            .storage
            .get_thread(&main_tid)
            .unwrap()
            .unwrap();
        let root_group_id = main_row.parent_thread_id.expect("root group").0.to_string();

        let old_node = ConversationNode::new(
            grein_core::model::NodeId::new(),
            Some(main_row.active_leaf_id),
            AuthorRole::User,
            "deleted secret history".to_string(),
        );
        engine.runtime.storage.insert_node(&old_node).unwrap();
        engine
            .runtime
            .storage
            .update_thread_leaf(&main_tid, &old_node.id)
            .unwrap();

        let sole_err = engine
            .delete_thread(&main.thread_id)
            .await
            .expect_err("deleting sole non-group agent thread must still fail");
        assert!(matches!(
            sole_err,
            EngineError::InvalidParams(ref msg) if msg == "cannot delete the only thread"
        ));

        let mut rx = engine.subscribe_tui_events();
        let next_active = engine
            .delete_thread(&root_group_id)
            .await
            .expect("deleting sole root group must auto-seed fresh root and thread");
        assert_ne!(next_active, main.thread_id);
        assert_ne!(next_active, root_group_id);
        assert!(!next_active.is_empty());

        let threads = engine.runtime.storage.list_threads().expect("list_threads");
        let new_tid = parse_typed_id::<ThreadId>(&next_active).expect("new_tid");
        let new_thread = threads
            .iter()
            .find(|t| t.id == new_tid)
            .expect("seeded starter thread present");
        assert_eq!(new_thread.kind, ThreadKind::Agent);
        assert!(new_thread.parent_thread_id.is_some());
        assert!(!threads.iter().any(|t| t.id == main_tid));

        let transcript = engine
            .get_thread_transcript(&next_active)
            .await
            .expect("fresh transcript");
        assert!(
            transcript.is_empty(),
            "auto-seeded starter thread must not inherit deleted conversation history: {transcript:?}"
        );

        let mut events = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            events.push(ev);
        }
        let created_idx = events
            .iter()
            .position(|e| matches!(e, EngineStreamEvent::ThreadCreated { thread } if thread.id == next_active))
            .expect("ThreadCreated emitted for seeded starter thread");
        let deleted_idx = events
            .iter()
            .position(|e| matches!(e, EngineStreamEvent::ThreadDeleted { thread_id, .. } if thread_id == &root_group_id))
            .expect("ThreadDeleted emitted for deleted root group");
        assert!(
            created_idx < deleted_idx,
            "ThreadCreated for auto-seeded thread should precede ThreadDeleted"
        );
    }

    #[tokio::test]
    async fn delete_group_with_dangling_parent_cascades_as_profile_root() {
        let engine = InProcessEngine::in_memory().expect("in_memory");
        let main = engine.ensure_main_thread().await.expect("main");
        let root_node = ConversationNode::new_root(AuthorRole::System, "");
        engine.runtime.storage.insert_node(&root_node).unwrap();

        let orphan_group_id = ThreadId::new_v7();
        let mut orphan_group = Thread::new(
            orphan_group_id,
            root_node.id,
            AnchorId::new(),
            root_node.id,
            ThreadStatus::Idle,
        )
        .with_kind(ThreadKind::Group)
        .with_title("OrphanRoot".to_string());
        orphan_group.parent_thread_id = Some(ThreadId::new_v7());
        engine.runtime.storage.insert_thread(&orphan_group).unwrap();

        let child = engine
            .create_agent_thread(
                Some("OrphanChild"),
                None,
                Some(&orphan_group_id.0.to_string()),
                None,
            )
            .await
            .expect("orphan child");

        let next = engine
            .delete_thread(&orphan_group_id.0.to_string())
            .await
            .expect("delete dangling-parent group");
        assert_eq!(next, main.thread_id);

        let ids: Vec<String> = engine
            .list_threads()
            .await
            .unwrap()
            .into_iter()
            .map(|t| t.thread_id)
            .collect();
        assert!(!ids.contains(&orphan_group_id.0.to_string()));
        assert!(!ids.contains(&child.thread_id));
    }

    #[tokio::test]
    async fn delete_group_pre_cancels_active_queued_and_permission_child_without_hanging() {
        let temp = tempfile::tempdir().expect("tempdir");
        let driver = Arc::new(DeleteStubDriver::new(true));
        let engine = build_engine_with_stub(temp.path(), Arc::clone(&driver), None);
        engine.set_test_cancel_grace_timeout(Duration::from_millis(60));

        let _main = engine.ensure_main_thread().await.expect("main");
        let doomed_group = engine.create_group(Some("Doomed"), None).await.expect("group");
        let doomed_child = engine
            .create_agent_thread(Some("BusyChild"), None, Some(&doomed_group.thread_id), None)
            .await
            .expect("child");
        let mut rx = engine.subscribe_tui_events();

        let eng_turn = Arc::clone(&engine);
        let child_id = doomed_child.thread_id.clone();
        let turn_task = tokio::spawn(async move {
            eng_turn.send_turn_for_thread(&child_id, "block on perm").await
        });

        timeout(Duration::from_secs(2), async {
            loop {
                if matches!(rx.recv().await, Some(EngineStreamEvent::PermissionRequested { .. })) {
                    break;
                }
            }
        })
        .await
        .expect("PermissionRequested");

        engine
            .enqueue_thread_turn(&doomed_child.thread_id, "queued followup", &[])
            .await
            .expect("enqueue followup");

        timeout(Duration::from_secs(3), engine.delete_thread(&doomed_group.thread_id))
            .await
            .expect("delete_thread must not hang on busy/permission/queued child")
            .expect("delete_thread ok");

        let _ = timeout(Duration::from_secs(2), turn_task).await;
        assert_eq!(
            *driver.perm_responses.lock().unwrap(),
            vec![None],
            "pre-cancel must respond None to pending permission before acquiring delete locks"
        );
        assert!(engine.runtime.lock().unwrap().pending_permissions.is_empty());

        let ids: Vec<String> = engine
            .list_threads()
            .await
            .unwrap()
            .into_iter()
            .map(|t| t.thread_id)
            .collect();
        assert!(!ids.contains(&doomed_group.thread_id));
        assert!(!ids.contains(&doomed_child.thread_id));

        engine.shutdown().await;
    }

    #[tokio::test]
    async fn agent_options_runs_skill_discovery_once_on_cold_start_and_zero_on_warm_session() {
        let temp = tempfile::tempdir().expect("tempdir");
        let driver = Arc::new(DeleteStubDriver::new(false));
        let discovery = Arc::new(CountingDiscovery {
            calls: AtomicUsize::new(0),
        });
        let engine = build_engine_with_stub(
            temp.path(),
            Arc::clone(&driver),
            Some(Arc::clone(&discovery) as Arc<dyn AgentCommandDiscoveryPort>),
        );
        let main = engine.ensure_main_thread().await.expect("main");

        let cold = engine.agent_options(&main.thread_id).await.expect("cold agent_options");
        assert_eq!(discovery.calls.load(Ordering::SeqCst), 1);
        assert!(cold.available_commands.iter().any(|c| c.name == "local-skill"));

        let warm = engine.agent_options(&main.thread_id).await.expect("warm agent_options");
        assert_eq!(discovery.calls.load(Ordering::SeqCst), 1);
        assert!(warm.available_commands.iter().any(|c| c.name == "local-skill"));

        engine.shutdown().await;
    }

    #[tokio::test]
    async fn delete_sole_non_group_thread_preserves_queue_and_permission() {
        let temp = tempfile::tempdir().expect("tempdir");
        let driver = Arc::new(DeleteStubDriver::new(true));
        let engine = build_engine_with_stub(temp.path(), Arc::clone(&driver), None);
        let main = engine.ensure_main_thread().await.expect("main");
        let mut rx = engine.subscribe_tui_events();
        let (eng_turn, tid) = (Arc::clone(&engine), main.thread_id.clone());
        let turn = tokio::spawn(async move { eng_turn.send_turn_for_thread(&tid, "wait").await });
        timeout(Duration::from_secs(2), async {
            while !matches!(rx.recv().await, Some(EngineStreamEvent::PermissionRequested { .. })) {}
        }).await.expect("PermissionRequested");
        engine.enqueue_thread_turn(&main.thread_id, "keep me", &[]).await.expect("enqueue");
        let err = engine.delete_thread(&main.thread_id).await.expect_err("sole delete rejected");
        assert!(matches!(err, EngineError::InvalidParams(ref m) if m == "cannot delete the only thread"));
        assert!(driver.perm_responses.lock().unwrap().is_empty());
        assert_eq!(engine.runtime.lock().unwrap().pending_permissions.len(), 1);
        assert!(engine.runtime.turn_queues.snapshot_all().iter().any(|q| q.thread_id == main.thread_id && q.queued_turns.len() == 1));
        turn.abort();
        engine.shutdown().await;
    }
}
