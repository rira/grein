use grein_core::model::AuthorRole;

use crate::app::{normalize_custom_name, App, FocusedPane, SidebarView, ThreadItem};
use crate::engine_port::{HydratedSession, HydratedThread, HydratedTurn, ThreadMeta};

use crate::runner::transcript_sync::{
    build_blocks_from_turns, parse_anchors_for_transcript, prune_split_for_threads, render_node,
};

pub(super) fn render_turns_md(turns: &[HydratedTurn]) -> String {
    let mut transcript = String::new();
    for turn in turns {
        let role = if turn.role.eq_ignore_ascii_case("user") {
            AuthorRole::User
        } else {
            AuthorRole::Assistant
        };
        transcript.push_str(&render_node(&role, &turn.content));
    }
    transcript
}

/// Seeds the app (threads, transcript nodes) from a hydrated session.
pub fn apply_hydrated_session(app: &mut App, session: &HydratedSession) {
    let prev_split = app.split.clone();
    app.thread_store.threads.clear();
    app.thread_store.thread_transcripts.clear();
    app.thread_store.thread_blocks.clear();
    app.thread_store.thread_blocks_synced_md.clear();
    app.thread_store.thread_statuses.clear();
    app.thread_store.streaming_assistant_threads.clear();
    app.thread_store.thread_thoughts.clear();
    app.thread_store.thread_meta.clear();
    app.thread_store.thread_subagents.clear();
    app.thread_store.thread_agent_meta.clear();
    app.thread_store.thread_context_usage.clear();
    app.thread_store.thread_config_options.clear();
    app.thread_store.thread_commands.clear();
    app.thread_store.thread_active_tool.clear();
    app.thread_store.thread_plans.clear();
    app.thread_store.thread_plan_collapsed.clear();
    app.thread_store.thread_active_tools.clear();
    app.thread_store.thread_turn_started_ms.clear();
    app.thread_store.thread_queued_turns.clear();
    app.thread_store.thread_queue_paused.clear();
    app.thread_store.cancelling_threads.clear();
    app.thread_store.pty_screens.clear();
    app.thread_store.pty_exit_codes.clear();
    app.thread_store.last_pty_sizes.clear();
    app.close_settings_modal_reverting();
    app.modals.clear_all_permissions_and_modals();
    app.interaction.settings_modal_hit_map = None;
    app.interaction.side_question_modal_hit_map = None;
    app.interaction.queued_strip_hit_map = None;
    app.clear_pane_selection();
    app.interaction.frozen_pty_snapshot = None;
    app.render_cache.invalidate();
    app.interaction.rename_prompt = None;
    app.worktree_panel.worktree_autocomplete_open = false;
    app.worktree_panel.worktree_autocomplete_idx = 0;
    app.worktree_panel.worktree_list_in_flight = false;
    app.worktree_panel.worktree_filter_active = false;
    app.worktree_panel.worktree_filter_query.clear();
    app.worktree_panel.worktrees.clear();
    app.worktree_panel.worktree_selected_idx = 0;
    app.worktree_panel.worktree_scroll_offset = 0;
    app.worktree_panel.worktree_diff_path = None;
    app.worktree_panel.worktree_diff_preview.clear();
    app.worktree_panel.worktree_diff_scroll = 0;
    app.worktree_panel.worktree_diff_max_scroll = 0;
    app.worktree_panel.worktree_diff_in_flight = None;
    app.worktree_panel.collapsed_worktree_repos.clear();
    app.worktree_panel.sidebar_view = SidebarView::Grein;
    app.composer.composer_completion = None;
    app.composer.composer_completion_dismissed = false;
    app.composer.slash_popup_idx = 0;
    app.composer.slash_popup_dismissed = false;
    app.composer.composer_history.reset_navigation();
    app.composer.pending_attachments.clear();
    app.thread_store.thread_pending_attachments.clear();
    app.clear_status_notice();
    app.interaction.transcript_search.clear();
    app.interaction.pending_g_prefix = false;
    app.thread_store.collapsed_threads.clear();
    app.thread_store.tree_has_children.clear();
    app.thread_store.tree_hidden_counts.clear();
    app.thread_store.last_visited_child.clear();
    app.interaction.expanded_subagent_groups.clear();
    app.reset_subagent_inspector_state();
    app.dopamine.unread_badges.clear();
    app.dopamine.copy_flash = None;
    app.dopamine.turn_metrics.clear();

    for t in &session.threads {
        let transcript = render_turns_md(&t.turns);
        let blocks = build_blocks_from_turns(&t.turns, t.active_user_node_id.as_deref());
        let anchors = parse_anchors_for_transcript(&transcript);
        app.thread_store.thread_blocks_synced_md
            .insert(t.id.clone(), transcript.clone());
        app.thread_store.thread_blocks.insert(t.id.clone(), blocks);
        app.thread_store.thread_transcripts.insert(t.id.clone(), transcript);
        if !t.queued_turns.is_empty() {
            app.thread_store
                .thread_queued_turns
                .insert(t.id.clone(), t.queued_turns.clone());
        }
        if t.queue_paused {
            app.thread_store.thread_queue_paused.insert(t.id.clone());
        }
        if t.active_user_node_id.is_some() {
            app.thread_store
                .thread_statuses
                .insert(t.id.clone(), "streaming".to_string());
        } else {
            app.thread_store
                .thread_statuses
                .entry(t.id.clone())
                .or_insert_with(|| "idle".to_string());
        }
        if t.agent_provider.is_some() {
            app.thread_store.thread_meta
                .entry(t.id.clone())
                .and_modify(|m| m.agent_provider = t.agent_provider.clone())
                .or_insert_with(|| ThreadMeta {
                    thread_id: t.id.clone(),
                    agent_provider: t.agent_provider.clone(),
                    ..ThreadMeta::default()
                });
        }
        app.thread_store.threads.push(ThreadItem {
            id: t.id.clone(),
            title: t.title.clone(),
            custom_name: normalize_custom_name(t.custom_name.as_deref()),
            anchors,
        });
    }

    let active_id = if !session.active_thread_id.is_empty()
        && session.threads.iter().any(|t| t.id == session.active_thread_id)
    {
        session.active_thread_id.clone()
    } else if let Some(first) = session.threads.first() {
        first.id.clone()
    } else {
        session.active_thread_id.clone()
    };

    if !active_id.is_empty() {
        app.thread_store.active_thread_id = active_id;
    }
    app.split = prune_split_for_threads(
        prev_split,
        &app.thread_store.threads,
        &app.thread_store.active_thread_id,
    );
    app.thread_store.active_transcript_md = app
        .thread_store.thread_transcripts
        .get(&app.thread_store.active_thread_id)
        .cloned()
        .unwrap_or_default();

    app.sync_anchors();
    app.select_active_thread_in_tree();
    app.interaction.pending_paste_targets.clear();
    app.bump_paste_context_generation();
}

pub(in crate::runner) fn apply_resumed_thread(app: &mut App, thread: HydratedThread, cwd: Option<String>) {
    let transcript = render_turns_md(&thread.turns);
    let blocks = build_blocks_from_turns(&thread.turns, thread.active_user_node_id.as_deref());
    let anchors = parse_anchors_for_transcript(&transcript);
    let incoming_custom = normalize_custom_name(thread.custom_name.as_deref());
    let tid = thread.id.clone();

    app.thread_store.thread_blocks_synced_md
        .insert(tid.clone(), transcript.clone());
    app.thread_store.thread_blocks.insert(tid.clone(), blocks);
    app.thread_store.thread_transcripts.insert(tid.clone(), transcript.clone());
    if thread.queued_turns.is_empty() {
        app.thread_store.thread_queued_turns.remove(&tid);
    } else {
        app.thread_store
            .thread_queued_turns
            .insert(tid.clone(), thread.queued_turns.clone());
    }
    if thread.queue_paused {
        app.thread_store.thread_queue_paused.insert(tid.clone());
    } else {
        app.thread_store.thread_queue_paused.remove(&tid);
    }
    if thread.active_user_node_id.is_some() {
        app.thread_store
            .thread_statuses
            .insert(tid.clone(), "streaming".to_string());
    } else {
        app.thread_store
            .thread_statuses
            .entry(tid.clone())
            .or_insert_with(|| "idle".to_string());
    }
    app.thread_store.streaming_assistant_threads.remove(&tid);
    app.thread_store.thread_thoughts.remove(&tid);
    app.thread_store.thread_active_tool.remove(&tid);
    app.thread_store.thread_active_tools.remove(&tid);
    app.thread_store.thread_turn_started_ms.remove(&tid);
    app.thread_store.cancelling_threads.remove(&tid);
    app.clear_thread_subagents_state(&tid);
    app.dopamine.turn_metrics.clear_thread(&tid);

    if thread.agent_provider.is_some() || cwd.is_some() {
        app.thread_store.thread_meta
            .entry(tid.clone())
            .and_modify(|m| {
                if thread.agent_provider.is_some() {
                    m.agent_provider = thread.agent_provider.clone();
                }
                if m.cwd.is_none() && cwd.is_some() {
                    m.cwd = cwd.clone();
                }
            })
            .or_insert_with(|| ThreadMeta {
                thread_id: tid.clone(),
                kind: grein_core::ThreadKind::Agent,
                cwd,
                custom_name: incoming_custom.clone(),
                agent_provider: thread.agent_provider.clone(),
                ..ThreadMeta::default()
            });
    }

    if let Some(existing) = app.thread_store.threads.iter_mut().find(|t| t.id == tid) {
        if !thread.title.trim().is_empty() {
            existing.title = thread.title.clone();
        }
        if incoming_custom.is_some() {
            existing.custom_name = incoming_custom;
        }
        existing.anchors = anchors;
    } else {
        app.thread_store.threads.push(ThreadItem {
            id: tid.clone(),
            title: thread.title.clone(),
            custom_name: incoming_custom,
            anchors,
        });
    }

    if app.thread_store.active_thread_id != tid {
        app.switch_thread(&tid);
    } else {
        app.thread_store.active_transcript_md = transcript;
        app.unfold_ancestors_for(&tid);
        app.sync_anchors();
        app.select_active_thread_in_tree();
    }
    app.transcript_viewport_mut(&tid).scroll_to_bottom();
    app.worktree_panel.sidebar_view = SidebarView::Grein;
    app.set_focus(FocusedPane::Composer);
    let display = if thread.title.trim().is_empty() {
        tid
    } else {
        thread.title.trim().to_string()
    };
    app.set_positive_toast(format!("Resumed: {display}"));
}
