use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use grein_core::model::AuthorRole;

use crate::app::{
    normalize_custom_name, ActiveToolActivity, App, FocusedPane, PendingPermission,
    PermissionUiMeta, SidebarView, ThreadItem, UrgentModal,
};
use crate::engine_port::{HydratedSession, HydratedThread, HydratedTurn, ThreadMeta};

use crate::runner::transcript_sync::{
    build_blocks_from_turns, parse_anchors_for_transcript, prune_split_for_threads, render_node,
};
use crate::transcript::{ThreadTranscript, TranscriptBlock};

fn sum_receipt_billed_tokens(blocks: &ThreadTranscript) -> u64 {
    blocks
        .blocks
        .iter()
        .filter_map(|block| match block {
            TranscriptBlock::TurnReceipt { billed_tokens, .. } => *billed_tokens,
            _ => None,
        })
        .sum()
}

pub fn hydration_thread_status_str(thread: &HydratedThread) -> &'static str {
    if thread.status != crate::engine_port::ThreadStatus::Idle {
        thread.status.as_str()
    } else if thread.active_user_node_id.is_some() {
        "streaming"
    } else {
        "idle"
    }
}

pub fn hydration_thread_is_active(thread: &HydratedThread) -> bool {
    !matches!(hydration_thread_status_str(thread), "idle" | "error")
}

pub(in crate::runner) struct ReconnectRuntimeSnapshot {
    thread_statuses: BTreeMap<String, String>,
    thread_active_tools: HashMap<String, Vec<ActiveToolActivity>>,
    thread_active_tool: HashMap<String, Option<String>>,
    thread_turn_started_ms: HashMap<String, u64>,
    thread_last_acp_activity_ms: HashMap<String, u64>,
    streaming_assistant_threads: BTreeSet<String>,
    thread_thoughts: BTreeMap<String, String>,
    cancelling_threads: HashMap<String, String>,
    thread_billed_tokens: HashMap<String, u64>,
    completed_idle_turns: HashMap<String, usize>,
    urgent_permissions: Vec<(PendingPermission, PermissionUiMeta)>,
    deferred_permissions: Vec<(PendingPermission, PermissionUiMeta)>,
}

fn completed_user_turn_count(blocks: &ThreadTranscript) -> Option<usize> {
    let has_terminal_receipt = blocks.blocks.last().is_some_and(|b| {
        matches!(
            b,
            TranscriptBlock::TurnReceipt { .. } | TranscriptBlock::TurnCancelled { .. }
        )
    });
    if !has_terminal_receipt {
        return None;
    }
    let count = blocks
        .blocks
        .iter()
        .filter(|b| matches!(b, TranscriptBlock::UserTurn { .. }))
        .count();
    Some(count)
}

impl ReconnectRuntimeSnapshot {
    pub(in crate::runner) fn capture(app: &App) -> Self {
        let urgent_permissions = app
            .modals
            .urgent_queue
            .iter()
            .filter_map(|u| match u {
                UrgentModal::Permission(p) => {
                    let meta = app
                        .modals
                        .permission_meta(&p.request_id)
                        .cloned()
                        .unwrap_or_default();
                    Some((p.clone(), meta))
                }
                _ => None,
            })
            .collect();
        let deferred_permissions = app
            .modals
            .deferred_permissions
            .iter()
            .map(|p| {
                let meta = app
                    .modals
                    .permission_meta(&p.request_id)
                    .cloned()
                    .unwrap_or_default();
                (p.clone(), meta)
            })
            .collect();
        let completed_idle_turns = app
            .thread_store
            .thread_statuses
            .iter()
            .filter(|(_, s)| s.as_str() == "idle")
            .filter_map(|(tid, _)| {
                let blocks = app.thread_store.thread_blocks.get(tid)?;
                Some((tid.clone(), completed_user_turn_count(blocks)?))
            })
            .collect();
        Self {
            thread_statuses: app.thread_store.thread_statuses.clone(),
            thread_active_tools: app.thread_store.thread_active_tools.clone(),
            thread_active_tool: app.thread_store.thread_active_tool.clone(),
            thread_turn_started_ms: app.thread_store.thread_turn_started_ms.clone(),
            thread_last_acp_activity_ms: app.thread_store.thread_last_acp_activity_ms.clone(),
            streaming_assistant_threads: app.thread_store.streaming_assistant_threads.clone(),
            thread_thoughts: app.thread_store.thread_thoughts.clone(),
            cancelling_threads: app.thread_store.cancelling_threads.clone(),
            thread_billed_tokens: app.thread_store.thread_billed_tokens.clone(),
            completed_idle_turns,
            urgent_permissions,
            deferred_permissions,
        }
    }

    pub(in crate::runner) fn restore(mut self, app: &mut App, session: &HydratedSession) {
        for t in &session.threads {
            if let Some(prev_tokens) = self.thread_billed_tokens.remove(&t.id) {
                if prev_tokens > 0 {
                    app.thread_store
                        .thread_billed_tokens
                        .entry(t.id.clone())
                        .and_modify(|cur| *cur = (*cur).max(prev_tokens))
                        .or_insert(prev_tokens);
                }
            }
        }

        let active_ids: HashSet<&str> = session
            .threads
            .iter()
            .filter(|t| hydration_thread_is_active(t))
            .map(|t| t.id.as_str())
            .collect();

        for &tid in &active_ids {
            if let Some(&prev_turns) = self.completed_idle_turns.get(tid) {
                let hydrated_turns = session.threads.iter().find(|t| t.id == tid).map_or(0, |t| {
                    t.turns
                        .iter()
                        .filter(|turn| turn.role.eq_ignore_ascii_case("user"))
                        .count()
                });
                if prev_turns >= hydrated_turns {
                    app.thread_store
                        .thread_statuses
                        .insert(tid.to_string(), "idle".to_string());
                    app.thread_store.streaming_assistant_threads.remove(tid);
                    app.thread_store.thread_active_tool.remove(tid);
                    app.thread_store.thread_active_tools.remove(tid);
                    app.thread_store.thread_turn_started_ms.remove(tid);
                    app.thread_store.thread_last_acp_activity_ms.remove(tid);
                    app.thread_store.thread_thoughts.remove(tid);
                    app.clear_stale_cancelling_for_status(tid, "idle");
                    if let Some(blocks) = app.thread_store.thread_blocks.get_mut(tid) {
                        blocks.clear_active_user_turns();
                    }
                    continue;
                }
            }
            if let Some(prev_status) = self.thread_statuses.get(tid) {
                let is_non_idle = !matches!(prev_status.as_str(), "idle" | "error");
                if is_non_idle {
                    let hydrated_is_coarse = app
                        .thread_store
                        .thread_statuses
                        .get(tid)
                        .map(String::as_str)
                        == Some("streaming");
                    if hydrated_is_coarse || prev_status == "cancelling" {
                        app.thread_store
                            .thread_statuses
                            .insert(tid.to_string(), prev_status.clone());
                    }
                }
            }
            if let Some(tools) = self.thread_active_tools.remove(tid) {
                if !tools.is_empty() {
                    app.thread_store
                        .thread_active_tools
                        .insert(tid.to_string(), tools);
                }
            }
            if let Some(tool) = self.thread_active_tool.remove(tid) {
                app.thread_store
                    .thread_active_tool
                    .insert(tid.to_string(), tool);
            }
            if let Some(started_ms) = self.thread_turn_started_ms.remove(tid) {
                app.thread_store
                    .thread_turn_started_ms
                    .insert(tid.to_string(), started_ms);
            }
            if let Some(last_ms) = self.thread_last_acp_activity_ms.remove(tid) {
                if last_ms > 0 {
                    app.thread_store
                        .thread_last_acp_activity_ms
                        .entry(tid.to_string())
                        .and_modify(|cur| *cur = (*cur).max(last_ms))
                        .or_insert(last_ms);
                }
            }
            if self.streaming_assistant_threads.contains(tid)
                && session
                    .threads
                    .iter()
                    .find(|t| t.id == tid)
                    .is_some_and(|t| {
                        t.turns
                            .last()
                            .is_some_and(|turn| turn.role.eq_ignore_ascii_case("assistant"))
                    })
            {
                app.thread_store
                    .streaming_assistant_threads
                    .insert(tid.to_string());
            }
            if let Some(thought) = self.thread_thoughts.remove(tid) {
                app.thread_store
                    .thread_thoughts
                    .insert(tid.to_string(), thought);
            }
            if let Some(cancel) = self.cancelling_threads.remove(tid) {
                app.thread_store
                    .cancelling_threads
                    .insert(tid.to_string(), cancel);
            }
        }

        let keep_perm = |perm: &PendingPermission| -> bool {
            perm.thread_id
                .as_deref()
                .map_or(!active_ids.is_empty(), |tid| active_ids.contains(tid))
        };
        for (perm, meta) in self.urgent_permissions {
            if keep_perm(&perm) {
                app.modals.push_permission_with_meta(perm, meta);
            }
        }
        for (perm, mut meta) in self.deferred_permissions {
            if keep_perm(&perm) && !app.modals.has_permission_id(&perm.request_id) {
                if let Some(ref tid) = perm.thread_id {
                    app.mark_unread_badge(tid, crate::app::UnreadBadge::Attention);
                }
                meta.deferred = true;
                app.modals
                    .permission_meta
                    .insert(perm.request_id.clone(), meta);
                app.modals.deferred_permissions.push_back(perm);
            }
        }
    }
}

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
    app.thread_store.thread_index.clear();
    app.thread_store.authoritative_meta_ids.clear();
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
    app.thread_store.thread_billed_tokens.clear();
    app.thread_store.thread_config_options.clear();
    app.thread_store.thread_commands.clear();
    app.thread_store.thread_active_tool.clear();
    app.thread_store.thread_plans.clear();
    app.thread_store.thread_plan_collapsed.clear();
    app.thread_store.thread_active_tools.clear();
    app.thread_store.thread_turn_started_ms.clear();
    app.thread_store.thread_last_acp_activity_ms.clear();
    app.thread_store.thread_queued_turns.clear();
    app.thread_store.thread_queue_paused.clear();
    app.thread_store.cancelling_threads.clear();
    app.interaction.thread_last_activity_ms.clear();
    app.composer.pending_edit_originals.clear();
    app.thread_store.pty_screens.clear();
    app.thread_store.pty_exit_codes.clear();
    app.thread_store.last_pty_sizes.clear();
    let _ = app.ui_prefs.stream_reveal.flush_all();
    app.composer.editing_queued = None;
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
    app.interaction.subagent_transcript_seqs.clear();
    app.interaction.subagent_transcript_generations.clear();
    app.interaction.subagent_latest_dispatch_ids.clear();
    app.interaction.subagent_pending_deltas.clear();
    app.reset_subagent_inspector_state();
    app.interaction.races.clear();
    app.reset_race_scorecard_state();
    app.interaction.thread_snapshots.clear();
    app.reset_snapshots_timeline_state();
    app.dopamine.unread_badges.clear();
    app.dopamine.copy_flash = None;
    app.dopamine.turn_metrics.clear();

    for t in &session.threads {
        let last_is_assistant = t
            .turns
            .last()
            .is_some_and(|turn| turn.role.eq_ignore_ascii_case("assistant"));
        let mut transcript = render_turns_md(&t.turns);
        if hydration_thread_is_active(t) && last_is_assistant {
            if let Some(stripped) = transcript.strip_suffix("\n\n") {
                transcript.truncate(stripped.len());
            }
            app.thread_store
                .streaming_assistant_threads
                .insert(t.id.clone());
        }
        let blocks = build_blocks_from_turns(&t.turns, t.active_user_node_id.as_deref());
        let billed = sum_receipt_billed_tokens(&blocks);
        if billed > 0 {
            app.thread_store
                .thread_billed_tokens
                .insert(t.id.clone(), billed);
        }
        let anchors = parse_anchors_for_transcript(&transcript);
        app.thread_store
            .thread_blocks_synced_md
            .insert(t.id.clone(), transcript.clone());
        app.thread_store.thread_blocks.insert(t.id.clone(), blocks);
        app.thread_store
            .thread_transcripts
            .insert(t.id.clone(), transcript);
        if !t.queued_turns.is_empty() {
            app.thread_store
                .thread_queued_turns
                .insert(t.id.clone(), t.queued_turns.clone());
        }
        if t.queue_paused {
            app.thread_store.thread_queue_paused.insert(t.id.clone());
        }
        let hydrated_status = hydration_thread_status_str(t);
        if hydration_thread_is_active(t) {
            if let Some(started) = t.turn_started_at_ms.filter(|&ms| ms > 0) {
                app.thread_store
                    .thread_turn_started_ms
                    .insert(t.id.clone(), started);
            }
            if let Some(last) = t
                .last_activity_at_ms
                .or(t.turn_started_at_ms)
                .filter(|&ms| ms > 0)
            {
                app.thread_store
                    .thread_last_acp_activity_ms
                    .insert(t.id.clone(), last);
            }
        }
        if hydrated_status != "idle" {
            app.thread_store
                .thread_statuses
                .insert(t.id.clone(), hydrated_status.to_string());
        } else {
            app.thread_store
                .thread_statuses
                .entry(t.id.clone())
                .or_insert_with(|| "idle".to_string());
        }
        if t.agent_provider.is_some() {
            app.thread_store
                .thread_meta
                .entry(t.id.clone())
                .and_modify(|m| m.agent_provider = t.agent_provider.clone())
                .or_insert_with(|| ThreadMeta {
                    thread_id: t.id.clone(),
                    agent_provider: t.agent_provider.clone(),
                    ..ThreadMeta::default()
                });
        }
        app.thread_store.push_thread(ThreadItem {
            id: t.id.clone(),
            title: t.title.clone(),
            custom_name: normalize_custom_name(t.custom_name.as_deref()),
            anchors,
        });
    }

    let active_id = if !session.active_thread_id.is_empty()
        && session
            .threads
            .iter()
            .any(|t| t.id == session.active_thread_id)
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
        .thread_store
        .thread_transcripts
        .get(&app.thread_store.active_thread_id)
        .cloned()
        .unwrap_or_default();

    app.sync_anchors();
    app.select_active_thread_in_tree();
    app.interaction.pending_paste_targets.clear();
    app.bump_paste_context_generation();
}

pub(in crate::runner) fn apply_resumed_thread(
    app: &mut App,
    thread: HydratedThread,
    cwd: Option<String>,
) {
    let transcript = render_turns_md(&thread.turns);
    let blocks = build_blocks_from_turns(&thread.turns, thread.active_user_node_id.as_deref());
    let tid = thread.id.clone();
    let billed = sum_receipt_billed_tokens(&blocks);
    if billed > 0 {
        app.thread_store
            .thread_billed_tokens
            .insert(tid.clone(), billed);
    } else {
        app.thread_store.thread_billed_tokens.remove(&tid);
    }
    let anchors = parse_anchors_for_transcript(&transcript);
    let incoming_custom = normalize_custom_name(thread.custom_name.as_deref());

    app.thread_store
        .thread_blocks_synced_md
        .insert(tid.clone(), transcript.clone());
    app.thread_store.thread_blocks.insert(tid.clone(), blocks);
    app.thread_store
        .thread_transcripts
        .insert(tid.clone(), transcript.clone());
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
    let hydrated_status = hydration_thread_status_str(&thread);
    if hydrated_status != "idle" {
        app.thread_store
            .thread_statuses
            .insert(tid.clone(), hydrated_status.to_string());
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
    app.thread_store.thread_last_acp_activity_ms.remove(&tid);
    if hydration_thread_is_active(&thread) {
        if let Some(started) = thread.turn_started_at_ms.filter(|&ms| ms > 0) {
            app.thread_store
                .thread_turn_started_ms
                .insert(tid.clone(), started);
        }
        if let Some(last) = thread
            .last_activity_at_ms
            .filter(|&ms| ms > 0)
            .or_else(|| thread.turn_started_at_ms.filter(|&ms| ms > 0))
        {
            app.thread_store
                .thread_last_acp_activity_ms
                .insert(tid.clone(), last);
        }
    }
    app.thread_store.cancelling_threads.remove(&tid);
    app.clear_thread_subagents_state(&tid);
    app.dopamine.turn_metrics.clear_thread(&tid);

    if thread.agent_provider.is_some() || cwd.is_some() {
        app.thread_store
            .thread_meta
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
        app.thread_store.push_thread(ThreadItem {
            id: tid.clone(),
            title: thread.title.clone(),
            custom_name: incoming_custom,
            anchors,
        });
    }

    let _ = app.ui_prefs.stream_reveal.flush_thread(&tid);
    if app
        .composer
        .editing_queued
        .as_ref()
        .is_some_and(|e| e.thread_id == tid)
    {
        app.composer.editing_queued = None;
        if app.thread_store.active_thread_id == tid {
            app.restore_stashed_thread_draft(&tid);
        }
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
