use std::collections::HashSet;

use crate::app::{normalize_custom_name, App, FocusedPane, SidebarView, ThreadItem};
use crate::engine_port::{HydratedThread, ThreadMeta};

use super::hydrate;
use super::snapshots;
use super::trace;
use crate::runner::transcript_sync::{
    build_blocks_from_turns, ensure_paragraph_break, parse_anchors_for_transcript,
    sync_thread_blocks_md, with_thread_transcript_mut,
};
use crate::runner::tree_order::rebuild_tree_nodes;

pub(super) fn cleanup_removed_thread_state(app: &mut App, thread_id: &str) {
    app.thread_store.remove_thread(thread_id);
    app.interaction.thread_last_activity_ms.remove(thread_id);
    app.composer
        .pending_edit_originals
        .retain(|(tid, _), _| tid != thread_id);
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
        .remove(&target)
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

pub(super) fn apply_thread_created(app: &mut App, thread: HydratedThread) {
    app.touch_thread_activity(&thread.id);
    app.interaction.rename_prompt = None;
    let incoming_custom = normalize_custom_name(thread.custom_name.as_deref());
    if let Some(existing) = app.thread_store.thread_by_id_mut(&thread.id) {
        if !thread.title.trim().is_empty() {
            existing.title = thread.title;
        }
        if incoming_custom.is_some() {
            existing.custom_name = incoming_custom;
        }
        if thread.agent_provider.is_some() {
            app.thread_store
                .thread_meta
                .entry(thread.id.clone())
                .and_modify(|m| m.agent_provider = thread.agent_provider.clone())
                .or_insert_with(|| ThreadMeta {
                    thread_id: thread.id,
                    agent_provider: thread.agent_provider.clone(),
                    ..ThreadMeta::default()
                });
        }
        rebuild_tree_nodes(app);
        return;
    }
    let transcript = hydrate::render_turns_md(&thread.turns);
    let blocks = build_blocks_from_turns(&thread.turns, thread.active_user_node_id.as_deref());
    let anchors = parse_anchors_for_transcript(&transcript);
    let new_id = thread.id.clone();
    app.thread_store
        .thread_blocks_synced_md
        .insert(new_id.clone(), transcript.clone());
    app.thread_store
        .thread_blocks
        .insert(new_id.clone(), blocks);
    app.thread_store
        .thread_transcripts
        .insert(new_id.clone(), transcript);
    if !thread.queued_turns.is_empty() {
        app.thread_store
            .thread_queued_turns
            .insert(new_id.clone(), thread.queued_turns);
    }
    if thread.queue_paused {
        app.thread_store.thread_queue_paused.insert(new_id.clone());
    }
    if thread.active_user_node_id.is_some() {
        app.thread_store
            .thread_statuses
            .insert(new_id.clone(), "streaming".to_string());
    } else {
        app.thread_store
            .thread_statuses
            .entry(new_id.clone())
            .or_insert_with(|| "idle".to_string());
    }
    if thread.agent_provider.is_some() {
        app.thread_store
            .thread_meta
            .entry(new_id.clone())
            .and_modify(|m| m.agent_provider = thread.agent_provider.clone())
            .or_insert_with(|| ThreadMeta {
                thread_id: new_id.clone(),
                agent_provider: thread.agent_provider.clone(),
                ..ThreadMeta::default()
            });
    }
    app.thread_store.push_thread(ThreadItem {
        id: new_id.clone(),
        title: thread.title,
        custom_name: incoming_custom,
        anchors,
    });
    app.switch_thread(&new_id);
    app.worktree_panel.sidebar_view = SidebarView::Grein;
    if app.is_terminal_thread(&new_id) {
        app.set_focus(FocusedPane::Terminal);
        app.maybe_request_pty_snapshot(&new_id);
    } else if app.is_group_thread(&new_id) {
        app.set_focus(FocusedPane::Tree);
    } else {
        app.set_focus(FocusedPane::Composer);
    }
}

pub(super) fn apply_thread_merged(
    app: &mut App,
    thread_id: String,
    target_thread_id: String,
    summary: String,
    source_title: Option<String>,
    git_branch: Option<String>,
    diff_stats: Option<(usize, usize)>,
) {
    let has_target = !target_thread_id.is_empty() && target_thread_id != thread_id;
    app.thread_store
        .thread_meta
        .entry(thread_id.clone())
        .and_modify(|m| m.merged = true)
        .or_insert_with(|| ThreadMeta {
            thread_id: thread_id.clone(),
            parent_thread_id: has_target.then(|| target_thread_id.clone()),
            inherited_turn_count: 0,
            merged: true,
            kind: grein_core::ThreadKind::Agent,
            cwd: None,
            git_branch: None,
            git_remote: None,
            git_dirty: 0,
            custom_name: None,
            agent_provider: None,
            workspace_root: None,
            ..ThreadMeta::default()
        });
    let display_source =
        app.display_title_for(&thread_id, source_title.as_deref().unwrap_or(&thread_id));
    if has_target {
        let landmark_source = git_branch
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                source_title
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
            .unwrap_or_else(|| {
                app.thread_store
                    .thread_meta
                    .get(&thread_id)
                    .and_then(|m| m.git_branch.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| display_source.clone())
            });
        let resolved_diff_stats = diff_stats.or_else(|| {
            app.thread_store
                .thread_meta
                .get(&thread_id)
                .filter(|m| m.git_added > 0 || m.git_deleted > 0)
                .map(|m| (m.git_added, m.git_deleted))
        });
        let clean_summary = summary.trim();
        let join_note = if clean_summary.is_empty() {
            format!("Joined from {display_source}")
        } else {
            format!("Joined from {display_source}: {clean_summary}")
        };
        let note = format!("> ↳ {join_note}\n\n");
        with_thread_transcript_mut(app, &target_thread_id, |buf| {
            ensure_paragraph_break(buf);
            buf.push_str(&note);
        });
        app.thread_store
            .thread_blocks
            .entry(target_thread_id.clone())
            .or_default()
            .push_join_landmark(landmark_source, resolved_diff_stats, clean_summary);
        sync_thread_blocks_md(app, &target_thread_id);
        app.render_cache.invalidate();
        app.transcript_viewport_mut(&target_thread_id)
            .scroll_to_bottom();
        if target_thread_id == app.thread_store.active_thread_id {
            app.sync_anchors();
        }
        let target_title = app.display_title_for(&target_thread_id, &target_thread_id);
        app.set_positive_toast(format!("Joined {display_source} → {target_title}"));
    } else {
        app.set_positive_toast(format!("Joined {display_source} to Shared Context"));
    }
    rebuild_tree_nodes(app);
}

pub(super) fn apply_thread_deleted(
    app: &mut App,
    thread_id: String,
    next_active_thread_id: String,
) {
    let _ = app.ui_prefs.stream_reveal.flush_thread(&thread_id);
    cleanup_removed_thread_state(app, &thread_id);
    app.clear_status_notice();
    if app.thread_store.active_thread_id == thread_id
        || !app
            .thread_store
            .contains_thread(&app.thread_store.active_thread_id)
    {
        activate_fallback_thread_after_removal(app, &next_active_thread_id);
    }
    let active_for_unfold = app.thread_store.active_thread_id.clone();
    if !active_for_unfold.is_empty() {
        app.split.sync_active_selection(active_for_unfold.clone());
    }
    app.unfold_ancestors_for(&active_for_unfold);
    rebuild_tree_nodes(app);
    app.select_active_thread_in_tree();
    app.sync_focus_for_active_thread();
    app.promote_eligible_deferred_permissions();
    app.composer.composer_completion_dismissed = false;
    let prev_cwd = app.composer.last_autocomplete_cwd.clone();
    app.refresh_autocomplete_context_for_active(prev_cwd);
    app.sync_composer_completion();
    let active = app.thread_store.active_thread_id.clone();
    app.maybe_request_pty_snapshot(&active);
    app.bump_paste_context_generation();
}

pub(super) fn apply_context_usage_updated(
    app: &mut App,
    thread_id: String,
    usage: grein_core::port::dto::ContextUsage,
) {
    if usage.window_tokens > 0 {
        app.thread_store
            .thread_context_usage
            .insert(thread_id, usage);
    } else if usage.used_tokens > 0 {
        let window_tokens = app
            .thread_store
            .thread_context_usage
            .get(&thread_id)
            .map_or(0, |prev| prev.window_tokens);
        if window_tokens > 0 {
            app.thread_store.thread_context_usage.insert(
                thread_id,
                grein_core::port::dto::ContextUsage::new(usage.used_tokens, window_tokens),
            );
        }
    } else {
        app.thread_store.thread_context_usage.remove(&thread_id);
    }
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
        app.thread_store
            .replace_threads(vec![item("r1"), item("opt1")]);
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
