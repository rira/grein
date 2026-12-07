use grein_core::model::AuthorRole;

use crate::app::{normalize_custom_name, App, FocusedPane, SidebarView, ThreadItem};
use crate::engine_port::{HydratedSession, HydratedThread, HydratedTurn, ThreadMeta};

use crate::runner::transcript_sync::{
    build_blocks_from_turns, parse_anchors_for_transcript, render_node,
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
    app.threads.clear();
    app.thread_transcripts.clear();
    app.thread_blocks.clear();
    app.thread_blocks_synced_md.clear();
    app.thread_statuses.clear();
    app.streaming_assistant_threads.clear();
    app.thread_thoughts.clear();
    app.thread_meta.clear();
    app.thread_subagents.clear();
    app.thread_agent_meta.clear();
    app.thread_context_usage.clear();
    app.thread_config_options.clear();
    app.thread_commands.clear();
    app.thread_active_tool.clear();
    app.thread_plans.clear();
    app.thread_plan_collapsed.clear();
    app.thread_active_tools.clear();
    app.thread_turn_started_ms.clear();
    app.pty_screens.clear();
    app.pty_exit_codes.clear();
    app.last_pty_sizes.clear();
    app.config_picker = None;
    app.theme_picker = None;
    app.agent_picker = None;
    app.profile_picker = None;
    app.session_picker = None;
    app.pin_slot_picker = None;
    app.pending_profile_enter = None;
    app.pending_worktree_delete = None;
    app.pending_thread_delete = None;
    app.pending_quit_confirm = None;
    app.rename_prompt = None;
    app.palette_active = false;
    app.palette_input.clear();
    app.palette_cursor = 0;
    app.palette_match_idx = 0;
    app.worktree_autocomplete_open = false;
    app.worktree_autocomplete_idx = 0;
    app.worktree_list_in_flight = false;
    app.worktree_filter_active = false;
    app.worktree_filter_query.clear();
    app.worktrees.clear();
    app.worktree_selected_idx = 0;
    app.worktree_scroll_offset = 0;
    app.worktree_diff_path = None;
    app.worktree_diff_preview.clear();
    app.worktree_diff_scroll = 0;
    app.worktree_diff_max_scroll = 0;
    app.worktree_diff_in_flight = None;
    app.collapsed_worktree_repos.clear();
    app.sidebar_view = SidebarView::Grein;
    app.help_scroll_offset = 0;
    app.help_max_scroll = 0;
    app.help_filter_active = false;
    app.help_filter_query.clear();
    app.composer_completion = None;
    app.composer_completion_dismissed = false;
    app.slash_popup_idx = 0;
    app.slash_popup_dismissed = false;
    app.composer_history.reset_navigation();
    app.pending_attachments.clear();
    app.thread_pending_attachments.clear();
    app.clear_status_notice();
    app.transcript_search.clear();
    app.pending_g_prefix = false;
    app.collapsed_threads.clear();
    app.tree_has_children.clear();
    app.tree_hidden_counts.clear();
    app.last_visited_child.clear();
    app.dopamine.unread_badges.clear();
    app.dopamine.copy_flash = None;
    app.dopamine.turn_metrics.clear();

    for t in &session.threads {
        let transcript = render_turns_md(&t.turns);
        let blocks = build_blocks_from_turns(&t.turns);
        let anchors = parse_anchors_for_transcript(&transcript);
        app.thread_blocks_synced_md
            .insert(t.id.clone(), transcript.clone());
        app.thread_blocks.insert(t.id.clone(), blocks);
        app.thread_transcripts.insert(t.id.clone(), transcript);
        app.thread_statuses
            .entry(t.id.clone())
            .or_insert_with(|| "idle".to_string());
        if t.agent_provider.is_some() {
            app.thread_meta
                .entry(t.id.clone())
                .and_modify(|m| m.agent_provider = t.agent_provider.clone())
                .or_insert_with(|| ThreadMeta {
                    thread_id: t.id.clone(),
                    agent_provider: t.agent_provider.clone(),
                    ..ThreadMeta::default()
                });
        }
        app.threads.push(ThreadItem {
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
        app.active_thread_id = active_id;
    }
    app.split = if app.active_thread_id.is_empty() {
        crate::split::SplitState::default()
    } else {
        crate::split::SplitState::with_active_stage(app.active_thread_id.clone())
    };
    app.active_transcript_md = app
        .thread_transcripts
        .get(&app.active_thread_id)
        .cloned()
        .unwrap_or_default();

    app.sync_anchors();
    app.select_active_thread_in_tree();
}

pub(in crate::runner) fn apply_resumed_thread(app: &mut App, thread: HydratedThread, cwd: Option<String>) {
    let transcript = render_turns_md(&thread.turns);
    let blocks = build_blocks_from_turns(&thread.turns);
    let anchors = parse_anchors_for_transcript(&transcript);
    let incoming_custom = normalize_custom_name(thread.custom_name.as_deref());
    let tid = thread.id.clone();

    app.thread_blocks_synced_md
        .insert(tid.clone(), transcript.clone());
    app.thread_blocks.insert(tid.clone(), blocks);
    app.thread_transcripts.insert(tid.clone(), transcript.clone());
    app.thread_statuses
        .entry(tid.clone())
        .or_insert_with(|| "idle".to_string());
    app.streaming_assistant_threads.remove(&tid);
    app.thread_thoughts.remove(&tid);
    app.thread_active_tool.remove(&tid);
    app.thread_active_tools.remove(&tid);
    app.thread_turn_started_ms.remove(&tid);
    app.dopamine.turn_metrics.clear_thread(&tid);

    if thread.agent_provider.is_some() || cwd.is_some() {
        app.thread_meta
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

    if let Some(existing) = app.threads.iter_mut().find(|t| t.id == tid) {
        if !thread.title.trim().is_empty() {
            existing.title = thread.title.clone();
        }
        if incoming_custom.is_some() {
            existing.custom_name = incoming_custom;
        }
        existing.anchors = anchors;
    } else {
        app.threads.push(ThreadItem {
            id: tid.clone(),
            title: thread.title.clone(),
            custom_name: incoming_custom,
            anchors,
        });
    }

    if app.active_thread_id != tid {
        app.switch_thread(&tid);
    } else {
        app.active_transcript_md = transcript;
        app.unfold_ancestors_for(&tid);
        app.sync_anchors();
        app.select_active_thread_in_tree();
    }
    app.transcript_viewport_mut(&tid).scroll_to_bottom();
    app.sidebar_view = SidebarView::Grein;
    app.set_focus(FocusedPane::Composer);
    let display = if thread.title.trim().is_empty() {
        tid
    } else {
        thread.title.trim().to_string()
    };
    app.set_positive_toast(format!("Resumed: {display}"));
}
