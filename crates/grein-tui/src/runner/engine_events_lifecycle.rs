use std::collections::HashSet;

use crate::app::{normalize_custom_name, App};
use crate::engine_port::ThreadMeta;

use super::snapshots;
use super::trace;
use crate::runner::tree_order::rebuild_tree_nodes;

pub(super) fn cleanup_removed_thread_state(app: &mut App, thread_id: &str) {
    app.thread_store.remove_thread(thread_id);
    app.interaction.thread_last_activity_ms.remove(thread_id);
    app.composer.pending_edit_originals.retain(|(tid, _), _| tid != thread_id);
    let _ = app.ui_prefs.stream_reveal.flush_thread(thread_id);
    if app
        .composer
        .editing_queued
        .as_ref()
        .is_some_and(|e| e.thread_id == thread_id)
    {
        app.composer.editing_queued = None;
    }
    app.clear_thread_subagents_state(thread_id);
    trace::on_thread_deleted(app, thread_id);
    snapshots::on_thread_deleted(app, thread_id);
    app.render_cache.remove_thread(thread_id);
    app.split.remove_thread(thread_id);
    app.clear_unread_badge(thread_id);
    app.dopamine.turn_metrics.clear_thread(thread_id);
    app.modals.clear_for_deleted_thread(thread_id);
    if app
        .interaction
        .rename_prompt
        .as_ref()
        .is_some_and(|r| r.thread_id == thread_id)
    {
        app.interaction.rename_prompt = None;
    }
    if app
        .interaction
        .pane_selection
        .as_ref()
        .is_some_and(|s| s.thread_id.as_deref() == Some(thread_id))
    {
        app.clear_pane_selection();
    }
    if app
        .interaction
        .frozen_pty_snapshot
        .as_ref()
        .is_some_and(|(id, _)| id == thread_id)
    {
        app.interaction.frozen_pty_snapshot = None;
    }
}

pub(super) fn activate_fallback_thread_after_removal(app: &mut App, preferred: &str) {
    app.interaction.transcript_search.clear();
    if app.thread_store.threads.is_empty() {
        app.thread_store.active_thread_id.clear();
        app.thread_store.active_transcript_md.clear();
        app.composer.input_buffer.clear();
        app.composer.cursor_position = 0;
        app.composer.pending_attachments.clear();
        return;
    }
    let target = if !preferred.is_empty() && app.thread_store.contains_thread(preferred) {
        preferred.to_string()
    } else {
        app.thread_store
            .threads
            .iter()
            .find(|t| !app.is_group_thread(&t.id))
            .or_else(|| app.thread_store.threads.first())
            .map(|t| t.id.clone())
            .unwrap_or_default()
    };
    app.thread_store.active_thread_id = target.clone();
    app.clear_unread_badge(&target);
    app.composer.input_buffer = app
        .thread_store
        .thread_drafts
        .get(&target)
        .cloned()
        .unwrap_or_default();
    app.composer.cursor_position = app.composer.input_buffer.len();
    app.composer.pending_attachments = app
        .thread_store
        .thread_pending_attachments
        .remove(&target)
        .unwrap_or_default();
    app.thread_store.active_transcript_md = app
        .thread_store
        .thread_transcripts
        .get(&target)
        .cloned()
        .unwrap_or_default();
    app.thread_store.thread_viewports.entry(target).or_default();
}

pub(in crate::runner) fn apply_thread_metadata(
    app: &mut App,
    meta: Vec<ThreadMeta>,
    prune_missing: bool,
) -> Vec<String> {
    if meta.is_empty() {
        return Vec::new();
    }
    let prev_authoritative_ids = if prune_missing {
        app.thread_store.authoritative_meta_ids.clone()
    } else {
        HashSet::new()
    };
    app.thread_store.rebuild_thread_index();
    let incoming_ids: HashSet<String> = meta.iter().map(|m| m.thread_id.clone()).collect();
    let thread_index = &app.thread_store.thread_index;
    let preserved_optimistic: Vec<(String, ThreadMeta)> = app
        .thread_store
        .thread_meta
        .drain()
        .filter(|(id, _)| {
            !incoming_ids.contains(id)
                && thread_index.contains_key(id)
                && !prev_authoritative_ids.contains(id)
        })
        .collect();
    app.thread_store.authoritative_meta_ids.clear();
    for (id, m) in preserved_optimistic {
        app.thread_store.thread_meta.insert(id, m);
    }
    for m in meta {
        if let Some(custom) = normalize_custom_name(m.custom_name.as_deref()) {
            if let Some(t) = app.thread_store.thread_by_id_mut(&m.thread_id) {
                t.custom_name = Some(custom);
            }
        }
        if m.kind == grein_core::ThreadKind::Group {
            if let Some(vp) = app.thread_store.thread_viewports.get_mut(&m.thread_id) {
                if vp.scroll_offset == 0 && vp.max_scroll == 0 {
                    vp.auto_scroll = false;
                }
            }
        }
        app.thread_store
            .authoritative_meta_ids
            .insert(m.thread_id.clone());
        app.thread_store.thread_meta.insert(m.thread_id.clone(), m);
    }
    let mut orphan_ids = Vec::new();
    let mut switched_active = false;
    let mut became_empty = false;
    if prune_missing && !app.thread_store.threads.is_empty() {
        orphan_ids = app
            .thread_store
            .threads
            .iter()
            .filter(|t| {
                prev_authoritative_ids.contains(&t.id)
                    && !app.thread_store.thread_meta.contains_key(&t.id)
            })
            .map(|t| t.id.clone())
            .collect();
        for orphan_id in &orphan_ids {
            cleanup_removed_thread_state(app, orphan_id);
        }
        if !orphan_ids.is_empty()
            && !app
                .thread_store
                .contains_thread(&app.thread_store.active_thread_id)
        {
            activate_fallback_thread_after_removal(app, "");
            if app.thread_store.threads.is_empty() {
                became_empty = true;
            } else if !app.thread_store.active_thread_id.is_empty() {
                app.split
                    .sync_active_selection(app.thread_store.active_thread_id.clone());
            }
            switched_active = true;
        }
    }
    let active = app.thread_store.active_thread_id.clone();
    app.unfold_ancestors_for(&active);
    rebuild_tree_nodes(app);
    if switched_active || became_empty {
        if !active.is_empty() {
            app.select_active_thread_in_tree();
        }
        app.sync_anchors();
        app.sync_focus_for_active_thread();
        app.promote_eligible_deferred_permissions();
        app.composer.composer_completion_dismissed = false;
        let prev_cwd = app.composer.last_autocomplete_cwd.clone();
        app.refresh_autocomplete_context_for_active(prev_cwd);
        app.sync_composer_completion();
        if !active.is_empty() {
            app.maybe_request_pty_snapshot(&active);
        }
        app.maybe_queue_terminal_resize();
        app.bump_paste_context_generation();
    } else {
        app.sync_focus_for_active_thread();
        if !active.is_empty() {
            app.maybe_request_pty_snapshot(&active);
        }
        app.maybe_queue_terminal_resize();
        let prev_cwd = app.composer.last_autocomplete_cwd.clone();
        app.refresh_autocomplete_context_for_active(prev_cwd);
    }
    orphan_ids
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::ThreadItem;
    use crate::engine_port::TuiEngineEvent;
    use crate::runner::dispatch_loop::{PendingLocalUserTurn, RunnerDispatchState};
    use crate::runner::local_events::process_streamed_engine_event;
    use grein_core::ThreadKind;

    fn item(id: &str) -> ThreadItem {
        ThreadItem {
            id: id.to_string(),
            title: id.to_string(),
            custom_name: None,
            anchors: Vec::new(),
        }
    }

    #[test]
    fn orphan_pruning_prefers_non_group_fallback_and_clears_queue_tracking() {
        let mut app = App::default();
        app.thread_store
            .replace_threads(vec![item("g1"), item("a1"), item("a2")]);
        app.thread_store
            .authoritative_meta_ids
            .extend(["g1", "a1", "a2"].into_iter().map(str::to_string));
        app.thread_store.active_thread_id = "a1".to_string();
        app.thread_store.thread_meta.insert(
            "g1".to_string(),
            ThreadMeta {
                thread_id: "g1".to_string(),
                kind: ThreadKind::Group,
                ..ThreadMeta::default()
            },
        );
        app.thread_store.thread_meta.insert(
            "a1".to_string(),
            ThreadMeta {
                thread_id: "a1".to_string(),
                kind: ThreadKind::Agent,
                ..ThreadMeta::default()
            },
        );
        app.thread_store.thread_meta.insert(
            "a2".to_string(),
            ThreadMeta {
                thread_id: "a2".to_string(),
                kind: ThreadKind::Agent,
                ..ThreadMeta::default()
            },
        );
        app.thread_store
            .thread_drafts
            .insert("a2".to_string(), "draft-a2".to_string());
        app.thread_store
            .thread_transcripts
            .insert("a2".to_string(), "transcript-a2".to_string());
        let prev_gen = app.interaction.paste_context_generation;

        let mut dispatch_state = RunnerDispatchState::default();
        dispatch_state
            .pending_local_user_turns
            .entry("a1".to_string())
            .or_default()
            .push_back(PendingLocalUserTurn {
                queue_id: None,
                raw_prompt: "hi".to_string(),
                attachment_count: 0,
            });
        dispatch_state
            .requested_agent_options
            .insert("a1".to_string());

        process_streamed_engine_event(
            &mut app,
            TuiEngineEvent::ThreadMetadataUpdated {
                meta: vec![
                    ThreadMeta {
                        thread_id: "g1".to_string(),
                        kind: ThreadKind::Group,
                        ..ThreadMeta::default()
                    },
                    ThreadMeta {
                        thread_id: "a2".to_string(),
                        kind: ThreadKind::Agent,
                        ..ThreadMeta::default()
                    },
                ],
            },
            &mut dispatch_state,
        );

        assert_eq!(app.thread_store.active_thread_id, "a2");
        assert_eq!(app.composer.input_buffer, "draft-a2");
        assert_eq!(app.thread_store.active_transcript_md, "transcript-a2");
        assert!(!dispatch_state.pending_local_user_turns.contains_key("a1"));
        assert!(!dispatch_state.requested_agent_options.contains("a1"));
        assert!(app.interaction.paste_context_generation > prev_gen);
    }

    #[test]
    fn apply_thread_metadata_preserves_optimistic_meta_and_clears_when_empty() {
        let mut app = App::default();
        app.thread_store.replace_threads(vec![item("r1"), item("opt1")]);
        app.thread_store
            .authoritative_meta_ids
            .insert("r1".to_string());
        app.thread_store.thread_meta.insert(
            "opt1".to_string(),
            ThreadMeta {
                thread_id: "opt1".to_string(),
                kind: ThreadKind::Group,
                ..ThreadMeta::default()
            },
        );

        let orphans = apply_thread_metadata(
            &mut app,
            vec![ThreadMeta {
                thread_id: "r1".to_string(),
                kind: ThreadKind::Agent,
                ..ThreadMeta::default()
            }],
            true,
        );
        assert!(orphans.is_empty());
        assert_eq!(
            app.thread_store.thread_meta.get("opt1").map(|m| m.kind),
            Some(ThreadKind::Group)
        );
        assert!(!app.thread_store.authoritative_meta_ids.contains("opt1"));

        app.thread_store.active_thread_id = "r1".to_string();
        app.thread_store.active_transcript_md = "old".to_string();
        app.composer.input_buffer = "stale".to_string();
        app.composer.cursor_position = 5;
        app.thread_store.remove_thread("opt1");
        let orphans = apply_thread_metadata(
            &mut app,
            vec![ThreadMeta {
                thread_id: "other".to_string(),
                kind: ThreadKind::Agent,
                ..ThreadMeta::default()
            }],
            true,
        );
        assert_eq!(orphans, vec!["r1".to_string()]);
        assert!(app.thread_store.threads.is_empty());
        assert!(app.thread_store.active_thread_id.is_empty());
        assert!(app.thread_store.active_transcript_md.is_empty());
        assert!(app.composer.input_buffer.is_empty());
        assert_eq!(app.composer.cursor_position, 0);
    }
}
