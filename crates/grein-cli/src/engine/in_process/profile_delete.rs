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
                    let (ack_tx, ack_rx) = tokio::sync::oneshot::channel();
                    if tx
                        .send(SessionListenerCmd::CancelUnsolicited { ack_tx })
                        .is_ok()
                    {
                        let _ = tokio::time::timeout(Duration::from_secs(2), ack_rx).await;
                    }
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

        let classify =
            |list: &[Thread]| -> Result<(Thread, bool, bool, HashSet<ThreadId>), EngineError> {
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
                    t.kind != ThreadKind::Group
                        && t.id != tid
                        && !initial_descendants.contains(&t.id)
                })
                .count();
            if initial_remaining == 0 && initial_target.kind != ThreadKind::Group {
                return Err(EngineError::InvalidParams(
                    "cannot delete the only thread".to_string(),
                ));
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
            .filter(|t| t.kind != ThreadKind::Group && t.id != tid && !descendants.contains(&t.id))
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
            async { while close_set.join_next().await.is_some() {} },
            self.runtime
                .cleanup_threads_snapshots_on_delete(&delete_order),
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
                    self.runtime
                        .emit_tui(EngineStreamEvent::ThreadMetadataUpdated { meta: vec![] });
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
#[path = "profile_delete_tests.rs"]
mod tests;
