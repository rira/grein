use std::collections::HashSet;

use grein_core::model::{Thread, ThreadId, ThreadKind};
use grein_core::port::dto::EngineStreamEvent;

use super::super::types::{parse_typed_id, storage_err, EngineError};
use super::thread_service::ThreadService;
use super::EngineRuntime;

impl ThreadService {
    pub(super) async fn delete_thread_profile_aware(
        &self,
        thread_id: &str,
    ) -> Result<String, EngineError> {
        let tid: ThreadId = parse_typed_id(thread_id)
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
        let canonical_id = tid.0.to_string();

        let (_turn_guards, threads, deleted_thread, is_profile_root, descendants) = loop {
            let initial_threads = self.runtime.storage.list_threads().map_err(storage_err)?;
            let initial_target = initial_threads
                .iter()
                .find(|t| t.id == tid)
                .cloned()
                .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
            let initial_is_root = initial_target.kind == ThreadKind::Group
                && initial_target.parent_thread_id.is_none();
            let initial_descendants = if initial_is_root {
                self.runtime.collect_descendant_ids(&initial_threads, tid)
            } else {
                HashSet::new()
            };
            let mut lock_ids: Vec<String> = initial_descendants
                .iter()
                .map(|id| id.0.to_string())
                .collect();
            lock_ids.push(canonical_id.clone());
            lock_ids.sort();
            lock_ids.dedup();

            let mut guards = Vec::with_capacity(lock_ids.len());
            for id in &lock_ids {
                guards.push(self.runtime.acquire_thread_turn_lock(id).await?);
            }

            let fresh_threads = self.runtime.storage.list_threads().map_err(storage_err)?;
            let fresh_target = fresh_threads
                .iter()
                .find(|t| t.id == tid)
                .cloned()
                .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
            let fresh_is_root =
                fresh_target.kind == ThreadKind::Group && fresh_target.parent_thread_id.is_none();
            let fresh_descendants = if fresh_is_root {
                self.runtime.collect_descendant_ids(&fresh_threads, tid)
            } else {
                HashSet::new()
            };
            if fresh_descendants == initial_descendants && fresh_is_root == initial_is_root {
                break (
                    guards,
                    fresh_threads,
                    fresh_target,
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
        if remaining_non_group == 0 {
            return Err(EngineError::InvalidParams(
                "cannot delete the only thread".to_string(),
            ));
        }

        let meta_before = self.runtime.compute_thread_metadata_async().await?;
        let parent_thread_id = meta_before
            .into_iter()
            .find(|m| m.thread_id == canonical_id)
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
                if let Some(provider) = self.runtime.driver_registry.get(&provider_id) {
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
                .cleanup_thread_snapshots_on_delete(&victim)
                .await;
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

        let meta_after = self.runtime.compute_thread_metadata_async().await?;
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
