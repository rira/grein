#[path = "engine_events_hydrate.rs"]
mod hydrate;
#[path = "engine_events_lifecycle.rs"]
mod lifecycle;
#[path = "engine_events_snapshots.rs"]
mod snapshots;
#[path = "engine_events_subagent.rs"]
mod subagent;
#[path = "engine_events_trace.rs"]
mod trace;
#[path = "engine_events_turn.rs"]
mod turn;

pub use hydrate::{apply_hydrated_session, hydration_thread_is_active, hydration_thread_status_str};
pub(in crate::runner) use hydrate::{apply_resumed_thread, ReconnectRuntimeSnapshot};
pub(in crate::runner) use lifecycle::apply_thread_metadata;
use lifecycle::{activate_fallback_thread_after_removal, cleanup_removed_thread_state};
pub use subagent::apply_subagent_transcript_updated;
pub(crate) use subagent::merge_entries_into_snapshot;

use grein_core::model::AuthorRole;

use crate::app::{
    find_config_option, normalize_custom_name, ActiveToolActivity,
    App, FocusedPane, SidebarView, ThreadItem,
};
use crate::engine_port::{SubagentStatus, ThreadMeta, TuiEngineEvent};
use crate::transcript::UserTurnStatus;

use super::transcript_sync::{
    append_stream_chunk_md, build_blocks_from_turns, ensure_paragraph_break, format_tool_result,
    format_user_display_prompt, now_epoch_ms, parse_anchors_for_transcript, render_node,
    strip_trailing_shell_stub, sync_thread_blocks_md, with_thread_transcript_mut,
};
use super::tree_order::rebuild_tree_nodes;

fn clear_stale_editing_queued(
    app: &mut App,
    thread_id: &str,
    removed_qid: Option<&str>,
    current_queued: Option<&[crate::engine_port::QueuedTurnSummary]>,
) {
    let is_stale = app.composer.editing_queued.as_ref().is_some_and(|edit| {
        edit.thread_id == thread_id
            && !edit.queue_id.starts_with("local-pending-")
            && (removed_qid == Some(edit.queue_id.as_str())
                || current_queued.is_some_and(|q| !q.iter().any(|i| i.queue_id == edit.queue_id)))
    });
    if is_stale {
        app.composer.editing_queued = None;
        app.set_persistent_notice("Queued turn already started — kept edits as draft");
    }
}

pub(super) fn apply_user_turn_started(
    app: &mut App,
    thread_id: String,
    queue_id: Option<String>,
    user_node_id: String,
    content: String,
    attachment_count: usize,
    matched_local: bool,
) {
    if let Some(ref qid) = queue_id {
        app.composer
            .pending_edit_originals
            .remove(&(thread_id.clone(), qid.clone()));
        let mut remove_key = false;
        if let Some(queued) = app.thread_store.thread_queued_turns.get_mut(&thread_id) {
            queued.retain(|item| item.queue_id != *qid);
            remove_key = queued.is_empty();
        }
        if remove_key {
            app.thread_store.thread_queued_turns.remove(&thread_id);
        }
        clear_stale_editing_queued(app, &thread_id, Some(qid.as_str()), None);
    }
    let removed_cancel = app.thread_store.cancelling_threads.remove(&thread_id);
    app.clear_cancelling_notice_for(&thread_id, removed_cancel.as_deref());
    app.prune_terminal_subagents_local(&thread_id);

    let display_prompt = format_user_display_prompt(&content, attachment_count);
    if matched_local {
        let bound = app
            .thread_store
            .thread_blocks
            .get_mut(&thread_id)
            .is_some_and(|blocks| {
                blocks.bind_pending_local_user_turn(&user_node_id, &content, &display_prompt)
            });
        if bound {
            let _ = app.ui_prefs.stream_reveal.flush_thread(&thread_id);
            app.thread_store.streaming_assistant_threads.remove(&thread_id);
            app.thread_store
                .thread_statuses
                .entry(thread_id)
                .or_insert_with(|| "streaming".to_string());
            return;
        }
    }

    if app
        .thread_store
        .thread_blocks
        .get(&thread_id)
        .is_some_and(|blocks| blocks.has_user_turn_node_id(&user_node_id))
    {
        let _ = app.ui_prefs.stream_reveal.flush_thread(&thread_id);
        app.thread_store.streaming_assistant_threads.remove(&thread_id);
        if let Some(blocks) = app.thread_store.thread_blocks.get_mut(&thread_id) {
            blocks.activate_user_turn_by_node_id(&user_node_id);
        }
        return;
    }

    flush_thread_stream_reveal(app, &thread_id);
    with_thread_transcript_mut(app, &thread_id, |buf| {
        ensure_paragraph_break(buf);
        buf.push_str(&render_node(&AuthorRole::User, &display_prompt));
    });
    app.thread_store
        .thread_blocks
        .entry(thread_id.clone())
        .or_default()
        .push_user_with_status(display_prompt, Some(user_node_id), UserTurnStatus::Active);
    sync_thread_blocks_md(app, &thread_id);
    if app.transcript_viewport(&thread_id).auto_scroll() {
        app.transcript_viewport_mut(&thread_id).scroll_to_bottom();
    }

    app.thread_store.streaming_assistant_threads.remove(&thread_id);
    app.thread_store.thread_thoughts.remove(&thread_id);
    app.thread_store.thread_active_tool.remove(&thread_id);
    app.thread_store.thread_active_tools.remove(&thread_id);
    app.dopamine.turn_metrics.clear_thread(&thread_id);
    let start_ctx = app
        .thread_store
        .thread_context_usage
        .get(&thread_id)
        .map_or(0, |u| u.used_tokens);
    app.dopamine
        .turn_metrics
        .record_turn_start_ctx(&thread_id, start_ctx);
    app.thread_store
        .thread_turn_started_ms
        .insert(thread_id.clone(), now_epoch_ms());
    app.thread_store
        .thread_statuses
        .insert(thread_id.clone(), "streaming".to_string());

    if thread_id == app.thread_store.active_thread_id {
        app.sync_anchors();
    } else {
        let anchors = app
            .thread_store
            .thread_transcripts
            .get(&thread_id)
            .map(|t| parse_anchors_for_transcript(t))
            .unwrap_or_default();
        if let Some(thread) = app.thread_store.thread_by_id_mut(&thread_id) {
            thread.anchors = anchors;
        }
        rebuild_tree_nodes(app);
    }
}

pub(crate) fn apply_stream_chunk_immediate(app: &mut App, thread_id: String, content: String) {
    app.thread_store.thread_thoughts.remove(&thread_id);
    if !app.thread_store.thread_turn_started_ms.contains_key(&thread_id) {
        app.thread_store
            .thread_turn_started_ms
            .insert(thread_id.clone(), now_epoch_ms());
    }
    let base_ctx = app
        .thread_store
        .thread_context_usage
        .get(&thread_id)
        .map_or(0, |u| u.used_tokens);
    app.dopamine
        .turn_metrics
        .record_turn_start_ctx(&thread_id, base_ctx);
    if !content.is_empty() {
        app.dopamine.turn_metrics.record_assistant_output(&thread_id);
    }
    if app
        .thread_store
        .thread_statuses
        .get(&thread_id)
        .map(String::as_str)
        != Some("streaming")
    {
        app.thread_store
            .thread_statuses
            .insert(thread_id.clone(), "streaming".to_string());
    }
    let is_first = !app
        .thread_store
        .streaming_assistant_threads
        .contains(&thread_id)
        && app
            .thread_store
            .streaming_assistant_threads
            .insert(thread_id.clone());
    append_stream_chunk_md(app, &thread_id, is_first, &content);
    if let Some(blocks) = app.thread_store.thread_blocks.get_mut(&thread_id) {
        blocks.append_assistant_chunk(&content);
    } else {
        let mut blocks = crate::transcript::ThreadTranscript::new();
        blocks.append_assistant_chunk(&content);
        app.thread_store
            .thread_blocks
            .insert(thread_id.clone(), blocks);
    }
}

pub(crate) fn flush_thread_stream_reveal(app: &mut App, thread_id: &str) {
    if let Some(remaining) = app.ui_prefs.stream_reveal.flush_thread(thread_id) {
        apply_stream_chunk_immediate(app, thread_id.to_string(), remaining);
    }
}

pub(crate) fn flush_all_stream_reveal(app: &mut App) {
    for (thread_id, remaining) in app.ui_prefs.stream_reveal.flush_all() {
        apply_stream_chunk_immediate(app, thread_id, remaining);
    }
}

/// Folds a streamed engine event into the app state.
pub fn apply_engine_event(app: &mut App, event: TuiEngineEvent) {
    match event {
        TuiEngineEvent::UserTurnStarted {
            thread_id,
            queue_id,
            user_node_id,
            content,
            attachment_count,
        } => {
            app.touch_thread_activity(&thread_id);
            apply_user_turn_started(
                app,
                thread_id,
                queue_id,
                user_node_id,
                content,
                attachment_count,
                false,
            );
        }
        TuiEngineEvent::TurnQueueUpdated {
            thread_id,
            queued,
            paused,
        } => {
            clear_stale_editing_queued(app, &thread_id, None, Some(&queued));
            app.composer.pending_edit_originals.retain(|(tid, qid), _| {
                tid != &thread_id
                    || qid.starts_with("local-pending-")
                    || queued.iter().any(|i| &i.queue_id == qid)
            });
            if queued.is_empty() {
                app.thread_store.thread_queued_turns.remove(&thread_id);
            } else {
                app.thread_store
                    .thread_queued_turns
                    .insert(thread_id.clone(), queued);
            }
            if paused {
                app.thread_store.thread_queue_paused.insert(thread_id);
            } else {
                app.thread_store.thread_queue_paused.remove(&thread_id);
            }
        }
        TuiEngineEvent::ThreadTranscriptUpdated { thread_id, turns } => {
            let _ = app.ui_prefs.stream_reveal.flush_thread(&thread_id);
            let active_node_id = app
                .thread_store
                .thread_blocks
                .get(&thread_id)
                .and_then(|b| b.active_user_node_id().map(str::to_string));
            let transcript = hydrate::render_turns_md(&turns);
            let blocks = build_blocks_from_turns(&turns, active_node_id.as_deref());
            let anchors = parse_anchors_for_transcript(&transcript);
            app.thread_store
                .thread_blocks_synced_md
                .insert(thread_id.clone(), transcript.clone());
            app.thread_store
                .thread_blocks
                .insert(thread_id.clone(), blocks);
            app.thread_store
                .thread_transcripts
                .insert(thread_id.clone(), transcript.clone());
            if thread_id == app.thread_store.active_thread_id {
                app.thread_store.active_transcript_md = transcript;
                app.sync_anchors();
            } else {
                if let Some(thread) = app.thread_store.thread_by_id_mut(&thread_id) {
                    thread.anchors = anchors;
                }
                rebuild_tree_nodes(app);
            }
            if app.transcript_viewport(&thread_id).auto_scroll() {
                app.transcript_viewport_mut(&thread_id).scroll_to_bottom();
            }
        }
        TuiEngineEvent::StreamChunk { thread_id, content } => {
            app.touch_thread_activity(&thread_id);
            if app.ui_prefs.stream_style == crate::app::StreamStyle::Instant {
                apply_stream_chunk_immediate(app, thread_id, content);
            } else {
                app.thread_store.thread_thoughts.remove(&thread_id);
                if app
                    .thread_store
                    .thread_statuses
                    .get(&thread_id)
                    .map(String::as_str)
                    != Some("streaming")
                {
                    app.thread_store
                        .thread_statuses
                        .insert(thread_id.clone(), "streaming".to_string());
                }
                app.ui_prefs.stream_reveal.push(&thread_id, &content);
            }
        }
        TuiEngineEvent::ThoughtChunk { thread_id, content } => {
            app.touch_thread_activity(&thread_id);
            app.thread_store.thread_turn_started_ms
                .entry(thread_id.clone())
                .or_insert_with(now_epoch_ms);
            let is_executing = app
                .thread_store.thread_statuses
                .get(&thread_id)
                .map(String::as_str)
                == Some("executing");
            if !is_executing {
                app.thread_store.thread_statuses
                    .insert(thread_id.clone(), "thinking".to_string());
            }
            app.thread_store.thread_thoughts
                .entry(thread_id)
                .or_default()
                .push_str(&content);
        }
        TuiEngineEvent::ToolInvoked {
            thread_id,
            tool_name,
            tool_call_id,
            summary,
            started_at_ms,
        } => {
            app.touch_thread_activity(&thread_id);
            flush_thread_stream_reveal(app, &thread_id);
            app.thread_store.thread_thoughts.remove(&thread_id);
            app.thread_store.thread_turn_started_ms
                .entry(thread_id.clone())
                .or_insert_with(now_epoch_ms);
            let base_ctx = app
                .thread_store.thread_context_usage
                .get(&thread_id)
                .map_or(0, |u| u.used_tokens);
            app.dopamine
                .turn_metrics
                .record_turn_start_ctx(&thread_id, base_ctx);
            let effective_started_at = started_at_ms.unwrap_or_else(now_epoch_ms);
            let activity = ActiveToolActivity {
                tool_call_id: tool_call_id.clone(),
                tool_name: tool_name.clone(),
                summary: summary.clone(),
                started_at_ms: effective_started_at,
            };
            let tools = app
                .thread_store.thread_active_tools
                .entry(thread_id.clone())
                .or_default();
            if let Some(ref call_id) = tool_call_id {
                app.dopamine
                    .turn_metrics
                    .record_tool_started(&thread_id, call_id);
                if let Some(existing) = tools
                    .iter_mut()
                    .find(|t| t.tool_call_id.as_deref() == Some(call_id.as_str()))
                {
                    *existing = activity;
                } else {
                    tools.push(activity);
                }
            } else {
                app.dopamine
                    .turn_metrics
                    .record_unnamed_tool_started(&thread_id);
                tools.push(activity);
            }
            app.thread_store.thread_active_tool
                .insert(thread_id.clone(), Some(tool_name.clone()));
            app.thread_store.thread_statuses
                .insert(thread_id.clone(), "executing".to_string());
            app.thread_store.thread_blocks
                .entry(thread_id.clone())
                .or_default()
                .start_tool_call(tool_call_id, tool_name, summary, started_at_ms);
            sync_thread_blocks_md(app, &thread_id);
        }
        TuiEngineEvent::ToolProgress {
            thread_id,
            tool_call_id,
            tool_name,
            status,
            summary,
            output,
            ..
        } => {
            if let Some(tools) = app.thread_store.thread_active_tools.get_mut(&thread_id) {
                let idx = match tool_call_id.as_deref() {
                    Some(call_id) => tools
                        .iter()
                        .rposition(|t| t.tool_call_id.as_deref() == Some(call_id)),
                    None => None,
                }
                .or_else(|| tools.iter().rposition(|t| t.tool_name == tool_name));
                if let Some(activity) = idx.and_then(|pos| tools.get_mut(pos)) {
                    if let Some(clean_sum) = summary
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        activity.summary = Some(clean_sum.to_string());
                    } else if activity.summary.is_none() {
                        if let Some(clean_st) = status
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            activity.summary = Some(clean_st.to_string());
                        }
                    }
                }
            }
            if let Some(blocks) = app.thread_store.thread_blocks.get_mut(&thread_id) {
                blocks.update_tool_call(
                    tool_call_id.as_deref(),
                    &tool_name,
                    status.as_deref(),
                    summary.as_deref(),
                    output.as_deref(),
                );
                sync_thread_blocks_md(app, &thread_id);
            }
        }
        TuiEngineEvent::ToolResult {
            thread_id,
            tool_name,
            output,
            tool_call_id,
            is_error,
            completed_at_ms,
        } => {
            app.thread_store.thread_thoughts.remove(&thread_id);
            if let Some(ref call_id) = tool_call_id {
                app.dopamine
                    .turn_metrics
                    .record_tool_finished(&thread_id, call_id);
            }
            if let Some(tools) = app.thread_store.thread_active_tools.get_mut(&thread_id) {
                let idx = match tool_call_id.as_deref() {
                    Some(call_id) => tools
                        .iter()
                        .rposition(|t| t.tool_call_id.as_deref() == Some(call_id)),
                    None => None,
                }
                .or_else(|| tools.iter().rposition(|t| t.tool_name == tool_name));
                if let Some(pos) = idx {
                    tools.remove(pos);
                }
                if tools.is_empty() {
                    app.thread_store.thread_active_tools.remove(&thread_id);
                    app.thread_store.thread_active_tool.remove(&thread_id);
                } else if let Some(last) = tools.last() {
                    app.thread_store.thread_active_tool
                        .insert(thread_id.clone(), Some(last.tool_name.clone()));
                }
            } else {
                app.thread_store.thread_active_tool.remove(&thread_id);
            }
            if app
                .thread_store.thread_statuses
                .get(&thread_id)
                .map(String::as_str)
                == Some("executing")
                && !app.thread_store.thread_active_tools.contains_key(&thread_id)
            {
                app.thread_store.thread_statuses
                    .insert(thread_id.clone(), "streaming".to_string());
            }
            let _ = format_tool_result(&tool_name, "");
            app.thread_store.thread_blocks
                .entry(thread_id.clone())
                .or_default()
                .complete_tool_call(
                    tool_call_id.as_deref(),
                    &tool_name,
                    output,
                    is_error,
                    completed_at_ms,
                );
            sync_thread_blocks_md(app, &thread_id);
        }
        TuiEngineEvent::ToolActivityUpdated {
            thread_id,
            tool_name,
        } => {
            app.thread_store.thread_thoughts.remove(&thread_id);
            if let Some(name) = tool_name {
                app.thread_store.thread_turn_started_ms
                    .entry(thread_id.clone())
                    .or_insert_with(now_epoch_ms);
                app.thread_store.thread_active_tool.insert(thread_id.clone(), Some(name));
                app.thread_store.thread_statuses
                    .insert(thread_id, "executing".to_string());
            } else {
                app.thread_store.thread_active_tool.remove(&thread_id);
                if app
                    .thread_store.thread_statuses
                    .get(&thread_id)
                    .map(String::as_str)
                    == Some("executing")
                {
                    app.thread_store.thread_statuses
                        .insert(thread_id, "streaming".to_string());
                }
            }
        }
        TuiEngineEvent::ShellOutput {
            thread_id,
            command,
            stdout,
            stderr,
            exit_code,
        } => {
            app.touch_thread_activity(&thread_id);
            flush_thread_stream_reveal(app, &thread_id);
            let mut body = String::new();
            if !stdout.is_empty() {
                body.push_str(stdout.trim_end_matches(['\r', '\n']));
            }
            if !stderr.is_empty() {
                let clean_stderr = stderr.trim_end_matches(['\r', '\n']);
                if !clean_stderr.is_empty() {
                    if !body.is_empty() {
                        body.push('\n');
                    }
                    body.push_str("[stderr]\n");
                    body.push_str(clean_stderr);
                }
            }
            let block = if body.is_empty() {
                format!("$ {command} (exit {exit_code})\n\n")
            } else {
                format!("$ {command} (exit {exit_code})\n```ansi\n{body}\n```\n\n")
            };
            with_thread_transcript_mut(app, &thread_id, |buf| {
                strip_trailing_shell_stub(buf, &command);
                ensure_paragraph_break(buf);
                buf.push_str(&block);
            });
            app.thread_store.thread_blocks
                .entry(thread_id.clone())
                .or_default()
                .complete_shell(&command, stdout, stderr, exit_code);
            sync_thread_blocks_md(app, &thread_id);
            app.thread_store.thread_active_tool.remove(&thread_id);
            app.thread_store.thread_turn_started_ms.remove(&thread_id);
            app.thread_store.streaming_assistant_threads.remove(&thread_id);
            app.dopamine.turn_metrics.clear_thread(&thread_id);
            app.thread_store.thread_statuses.insert(thread_id.clone(), "idle".to_string());
            if thread_id == app.thread_store.active_thread_id {
                app.sync_anchors();
            }
        }
        TuiEngineEvent::ThreadCreated { thread } => {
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
                    app.thread_store.thread_meta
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
            let blocks =
                build_blocks_from_turns(&thread.turns, thread.active_user_node_id.as_deref());
            let anchors = parse_anchors_for_transcript(&transcript);
            let new_id = thread.id.clone();
            app.thread_store.thread_blocks_synced_md
                .insert(new_id.clone(), transcript.clone());
            app.thread_store.thread_blocks.insert(new_id.clone(), blocks);
            app.thread_store.thread_transcripts.insert(new_id.clone(), transcript);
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
                app.thread_store.thread_statuses
                    .entry(new_id.clone())
                    .or_insert_with(|| "idle".to_string());
            }
            if thread.agent_provider.is_some() {
                app.thread_store.thread_meta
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
        TuiEngineEvent::ThreadTitleUpdated { thread_id, title } => {
            if let Some(thread) = app.thread_store.thread_by_id_mut(&thread_id) {
                thread.title = title;
            }
            rebuild_tree_nodes(app);
        }
        TuiEngineEvent::ThreadCustomNameUpdated {
            thread_id,
            custom_name,
        } => {
            let normalized = normalize_custom_name(custom_name.as_deref());
            if let Some(thread) = app.thread_store.thread_by_id_mut(&thread_id) {
                thread.custom_name = normalized.clone();
            }
            if let Some(meta) = app.thread_store.thread_meta.get_mut(&thread_id) {
                meta.custom_name = normalized;
            }
            rebuild_tree_nodes(app);
        }
        TuiEngineEvent::ThreadMerged {
            thread_id,
            target_thread_id,
            summary,
            source_title,
            git_branch,
            diff_stats,
        } => {
            let has_target = !target_thread_id.is_empty() && target_thread_id != thread_id;
            app.thread_store.thread_meta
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
            let display_source = app.display_title_for(
                &thread_id,
                source_title.as_deref().unwrap_or(&thread_id),
            );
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
                        app.thread_store.thread_meta
                            .get(&thread_id)
                            .and_then(|m| m.git_branch.as_deref())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .unwrap_or_else(|| display_source.clone())
                    });
                let resolved_diff_stats = diff_stats.or_else(|| {
                    app.thread_store.thread_meta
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
                app.thread_store.thread_blocks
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
        TuiEngineEvent::ThreadMetadataUpdated { meta } => {
            let _ = apply_thread_metadata(app, meta, true);
        }
        TuiEngineEvent::ThreadDeleted {
            thread_id,
            next_active_thread_id,
        } => {
            let _ = app.ui_prefs.stream_reveal.flush_thread(&thread_id);
            cleanup_removed_thread_state(app, &thread_id);
            app.clear_status_notice();
            if app.thread_store.active_thread_id == thread_id
                || !app.thread_store.contains_thread(&app.thread_store.active_thread_id)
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
        TuiEngineEvent::AgentMetaUpdated {
            thread_id,
            model,
            mode,
            effort,
        } => {
            if model.is_none() && mode.is_none() && effort.is_none() {
                app.thread_store.thread_agent_meta.remove(&thread_id);
            } else {
                let entry = app.thread_store.thread_agent_meta.entry(thread_id).or_default();
                if model.is_some() {
                    entry.0 = model;
                }
                if mode.is_some() {
                    entry.1 = mode;
                }
                if effort.is_some() {
                    entry.2 = effort;
                }
            }
        }
        TuiEngineEvent::AgentConfigUpdated {
            thread_id,
            config_options,
        } => {
            if config_options.is_empty() {
                app.thread_store.thread_config_options.remove(&thread_id);
                if app
                    .modals
                    .config_picker()
                    .is_some_and(|p| p.thread_id == thread_id)
                {
                    app.modals.active = None;
                }
                return;
            }
            app.sync_agent_meta_from_config_options(&thread_id, &config_options);
            if let Some(picker) = app.modals.config_picker_mut() {
                if picker.thread_id == thread_id {
                    if let Some(opt) = find_config_option(&config_options, &picker.config_id) {
                        picker.current_value = opt.current_value.clone();
                        if !opt.options.is_empty() {
                            picker.options = opt.options.clone();
                            picker.selected_index =
                                picker.selected_index.min(picker.options.len() - 1);
                        }
                    }
                }
            }
            app.thread_store.thread_config_options.insert(thread_id, config_options);
        }
        TuiEngineEvent::AgentCommandsUpdated {
            thread_id,
            commands,
        } => {
            let is_active = thread_id == app.thread_store.active_thread_id;
            if commands.is_empty() {
                app.thread_store.thread_commands.remove(&thread_id);
            } else {
                app.thread_store.thread_commands.insert(thread_id, commands);
            }
            if is_active {
                app.sync_composer_completion();
            }
        }
        TuiEngineEvent::ContextUsageUpdated { thread_id, usage } => {
            if usage.window_tokens > 0 {
                app.thread_store.thread_context_usage.insert(thread_id, usage);
            } else if usage.used_tokens > 0 {
                let window_tokens = app
                    .thread_store.thread_context_usage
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
        TuiEngineEvent::SubagentUpdated {
            thread_id,
            subagent,
        } => {
            let subagent_id = subagent.id.clone();
            let list = app
                .thread_store
                .thread_subagents
                .entry(thread_id.clone())
                .or_default();
            if let Some(existing) = list.iter_mut().find(|s| s.id == subagent.id) {
                *existing = subagent;
            } else {
                list.push(subagent);
            }
            if app
                .interaction
                .inspected_subagent
                .as_ref()
                .is_some_and(|(p, s)| p == &thread_id && s == &subagent_id)
            {
                app.queue_subagent_transcript_fetch(&thread_id, &subagent_id, true);
            }
            rebuild_tree_nodes(app);
        }
        TuiEngineEvent::SubagentRemoved { thread_id, subagent_id } => {
            app.remove_subagent_inspector_metadata(&thread_id, &subagent_id);
            let mut has_terminal = false;
            if let Some(list) = app.thread_store.thread_subagents.get_mut(&thread_id) {
                list.retain(|s| s.id != subagent_id);
                has_terminal = list.iter().any(|s| s.status != SubagentStatus::Running);
                if list.is_empty() {
                    app.thread_store.thread_subagents.remove(&thread_id);
                }
            }
            if !has_terminal {
                app.interaction.expanded_subagent_groups.remove(&thread_id);
            }
            if app.interaction.inspected_subagent.as_ref().is_some_and(|(p, s)| p == &thread_id && s == &subagent_id) {
                app.exit_subagent_inspector();
            } else {
                rebuild_tree_nodes(app);
            }
        }
        TuiEngineEvent::SubagentTranscriptUpdated {
            thread_id,
            subagent_id,
            seq,
            entries,
            replace,
            has_rich_log,
        } => {
            subagent::apply_subagent_transcript_updated(
                app,
                &thread_id,
                &subagent_id,
                seq,
                entries,
                replace,
                has_rich_log,
            );
        }
        TuiEngineEvent::ExecutionSpanUpdated { thread_id, span } => {
            trace::on_execution_span_updated(app, &thread_id, *span);
        }
        TuiEngineEvent::RaceUpdated { race } => {
            app.upsert_race_snapshot(*race);
        }
        TuiEngineEvent::SnapshotCreated { snapshot } => snapshots::on_snapshot_created(app, *snapshot),
        TuiEngineEvent::SnapshotPruned { thread_id, snapshot_ids } => {
            snapshots::on_snapshot_pruned(app, &thread_id, &snapshot_ids);
        }
        TuiEngineEvent::SideQuestionChunk {
            question_id,
            text,
            thought,
        } => {
            if let Some(sq) = app.modals.side_question_mut() {
                sq.apply_chunk(&question_id, &text, thought);
            }
        }
        TuiEngineEvent::SideQuestionCompleted {
            question_id,
            acp_session_id,
            answer,
            context_mode,
        } => {
            if let Some(sq) = app.modals.side_question_mut() {
                sq.apply_completed(&question_id, acp_session_id, answer, context_mode);
            }
        }
        TuiEngineEvent::SideQuestionError {
            question_id,
            message,
        } => {
            if let Some(sq) = app.modals.side_question_mut() {
                sq.apply_error(&question_id, message);
            }
        }
        TuiEngineEvent::WorktreeDiffStatsUpdated { stats } => app.apply_worktree_diff_stats(stats),
        other => {
            match &other {
                TuiEngineEvent::TurnCompleted { thread_id, .. }
                | TuiEngineEvent::TurnCancelled { thread_id, .. }
                | TuiEngineEvent::ThreadError { thread_id, .. } => {
                    flush_thread_stream_reveal(app, thread_id);
                }
                TuiEngineEvent::Error { .. } => {
                    let active = app.thread_store.active_thread_id.clone();
                    flush_thread_stream_reveal(app, &active);
                }
                _ => {}
            }
            turn::apply_turn_or_status_event(app, other);
        }
    }
}

#[cfg(test)]
#[path = "engine_events_tests.rs"]
mod tests;
