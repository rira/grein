use crate::app::render_cache::StatusNoticeKind;
use crate::app::{
    write_terminal_escape_if_tty, App, PendingPermission, UnreadBadge, DEFAULT_TOAST_TTL,
};
use crate::engine_port::{PlanEntryStatus, TuiEngineEvent};
use crate::transcript::TranscriptBlock;

use crate::runner::transcript_sync::{
    ensure_paragraph_break, now_epoch_ms, parse_anchors_for_transcript, sync_thread_blocks_md,
    with_thread_transcript_mut,
};
use crate::runner::tree_order::rebuild_tree_nodes;

fn sync_anchors_or_background_tree(app: &mut App, thread_id: &str) {
    if thread_id == app.thread_store.active_thread_id {
        app.sync_anchors();
    } else {
        let anchors = app
            .thread_store
            .thread_transcripts
            .get(thread_id)
            .map(|t| parse_anchors_for_transcript(t))
            .unwrap_or_default();
        if let Some(thread) = app
            .thread_store
            .threads
            .iter_mut()
            .find(|t| t.id == thread_id)
        {
            thread.anchors = anchors;
        }
        rebuild_tree_nodes(app);
    }
}

pub(super) fn record_acp_activity_for_event(app: &mut App, event: &TuiEngineEvent) {
    let tid = match event {
        TuiEngineEvent::UserTurnStarted { thread_id, .. }
        | TuiEngineEvent::StreamChunk { thread_id, .. }
        | TuiEngineEvent::ThoughtChunk { thread_id, .. }
        | TuiEngineEvent::ToolInvoked { thread_id, .. }
        | TuiEngineEvent::ToolProgress { thread_id, .. }
        | TuiEngineEvent::ToolResult { thread_id, .. }
        | TuiEngineEvent::ToolActivityUpdated { thread_id, .. }
        | TuiEngineEvent::PlanUpdated { thread_id, .. }
        | TuiEngineEvent::SubagentUpdated { thread_id, .. }
        | TuiEngineEvent::SubagentTranscriptUpdated { thread_id, .. }
        | TuiEngineEvent::ExecutionSpanUpdated { thread_id, .. } => thread_id.as_str(),
        TuiEngineEvent::PermissionRequested {
            thread_id: Some(tid),
            ..
        } => tid.as_str(),
        TuiEngineEvent::ThreadStatusChanged { thread_id, status }
            if matches!(
                status.as_str(),
                "waiting" | "streaming" | "executing" | "thinking" | "connecting"
            ) =>
        {
            thread_id.as_str()
        }
        _ => return,
    };
    app.thread_store.touch_acp_activity_at(tid, now_epoch_ms());
    app.touch_thread_activity(tid);
}

pub(super) fn apply_turn_or_status_event(app: &mut App, event: TuiEngineEvent) {
    match event {
        TuiEngineEvent::TurnCompleted {
            thread_id,
            billed_tokens,
        } => {
            app.touch_thread_activity(&thread_id);
            let had_thoughts = app
                .thread_store
                .thread_thoughts
                .get(&thread_id)
                .is_some_and(|t| !t.trim().is_empty());
            let removed_cancel = app.thread_store.cancelling_threads.remove(&thread_id);
            let was_cancelling = removed_cancel.is_some();
            app.clear_cancelling_notice_for(&thread_id, removed_cancel.as_deref());
            app.thread_store
                .streaming_assistant_threads
                .remove(&thread_id);
            app.thread_store.thread_thoughts.remove(&thread_id);
            app.thread_store.thread_active_tool.remove(&thread_id);
            app.thread_store.thread_active_tools.remove(&thread_id);
            let (tool_count, start_ctx_opt, has_assistant_or_tools) =
                app.dopamine.turn_metrics.finish_turn(&thread_id);
            if let Some(tokens) = billed_tokens {
                if tokens > 0 {
                    *app.thread_store
                        .thread_billed_tokens
                        .entry(thread_id.clone())
                        .or_insert(0) += tokens;
                }
            }
            if !has_assistant_or_tools && !had_thoughts && !was_cancelling {
                if let Some(TranscriptBlock::UserTurn { content, .. }) = app
                    .thread_store
                    .thread_blocks
                    .get(&thread_id)
                    .and_then(|tb| tb.blocks.last())
                {
                    let trimmed_user = content.trim();
                    if trimmed_user.starts_with('/') {
                        let cmd_head = trimmed_user.split_whitespace().next().unwrap_or("/command");
                        app.set_typed_notice(
                            StatusNoticeKind::Warning,
                            format!(
                                "{cmd_head} completed with no output (agent may not support it)"
                            ),
                            None,
                        );
                    }
                }
            }
            let end_ctx = app
                .thread_store
                .thread_context_usage
                .get(&thread_id)
                .map(|u| u.used_tokens);
            let ctx_delta_tokens = match (start_ctx_opt, end_ctx) {
                (Some(start), Some(end)) if end > start => Some(end - start),
                _ => None,
            };
            let started_ms = app.thread_store.thread_turn_started_ms.remove(&thread_id);
            app.thread_store
                .thread_last_acp_activity_ms
                .remove(&thread_id);
            let is_background = thread_id != app.thread_store.active_thread_id;
            let elapsed_ms_opt = started_ms
                .filter(|&s| s > 0)
                .map(|start| now_epoch_ms().saturating_sub(start));
            let elapsed_ms = elapsed_ms_opt.unwrap_or(0);
            if has_assistant_or_tools
                && (elapsed_ms >= 500 || tool_count > 0 || billed_tokens.is_some_and(|b| b > 0))
            {
                app.thread_store
                    .thread_blocks
                    .entry(thread_id.clone())
                    .or_default()
                    .push_turn_receipt(elapsed_ms, tool_count, ctx_delta_tokens, billed_tokens);
            }
            if let Some(elapsed_ms) = elapsed_ms_opt {
                if elapsed_ms >= 500
                    && (app.interaction.status_notice.is_none() || app.toast.expires_at.is_some())
                {
                    app.set_positive_toast(crate::app::format_done_toast(elapsed_ms));
                }
            }
            if is_background {
                crate::app::render_cache::ring_terminal_bell_if_tty();
                app.mark_unread_badge(&thread_id, UnreadBadge::Completed);
            }
            if app.dopamine.desktop_notifications
                && !app.interaction.terminal_focused
                && elapsed_ms_opt.is_some_and(|ms| ms >= 10_000)
            {
                let elapsed_s = elapsed_ms_opt.unwrap_or(0) / 1000;
                let thread_label = app.display_title_for(&thread_id, &thread_id);
                let body = format!("{thread_label} finished ({elapsed_s}s)");
                if let Some(seq) = app.services.terminal.encode_notification("Grein", &body) {
                    write_terminal_escape_if_tty(&seq);
                }
            }
            if let Some(entries) = app.thread_store.thread_plans.get(&thread_id) {
                let has_active_step = entries.iter().any(|e| {
                    matches!(
                        e.status,
                        PlanEntryStatus::InProgress | PlanEntryStatus::Pending
                    )
                });
                if !has_active_step {
                    app.thread_store
                        .thread_plan_collapsed
                        .insert(thread_id.clone(), true);
                }
            }
            if let Some(blocks) = app.thread_store.thread_blocks.get_mut(&thread_id) {
                if was_cancelling {
                    blocks.cancel_unfinished_tools();
                }
                blocks.clear_active_user_turns();
            }
            app.thread_store
                .thread_statuses
                .insert(thread_id.clone(), "idle".to_string());
            with_thread_transcript_mut(app, &thread_id, ensure_paragraph_break);
            sync_thread_blocks_md(app, &thread_id);
            sync_anchors_or_background_tree(app, &thread_id);
        }
        TuiEngineEvent::TurnCancelled {
            thread_id,
            stop_reason,
            billed_tokens,
        } => {
            app.touch_thread_activity(&thread_id);
            if let Some(tokens) = billed_tokens {
                if tokens > 0 {
                    *app.thread_store
                        .thread_billed_tokens
                        .entry(thread_id.clone())
                        .or_insert(0) += tokens;
                }
            }
            let removed_cancel = app.thread_store.cancelling_threads.remove(&thread_id);
            let was_cancelling = removed_cancel.is_some();
            let notice_is_cancelling_this_thread =
                app.is_cancelling_notice_for(&thread_id, removed_cancel.as_deref());
            let foreground_local_cancel =
                was_cancelling && thread_id == app.thread_store.active_thread_id;
            app.purge_permissions_for_thread(&thread_id);
            app.thread_store
                .streaming_assistant_threads
                .remove(&thread_id);
            app.thread_store.thread_thoughts.remove(&thread_id);
            app.thread_store.thread_active_tool.remove(&thread_id);
            app.thread_store.thread_active_tools.remove(&thread_id);
            let (tool_count, _start_ctx_opt, has_assistant_or_tools) =
                app.dopamine.turn_metrics.finish_turn(&thread_id);
            let started_ms = app.thread_store.thread_turn_started_ms.remove(&thread_id);
            app.thread_store
                .thread_last_acp_activity_ms
                .remove(&thread_id);
            let elapsed_ms = started_ms
                .filter(|&s| s > 0)
                .map_or(0, |start| now_epoch_ms().saturating_sub(start));
            let has_turn_activity =
                if let Some(blocks) = app.thread_store.thread_blocks.get_mut(&thread_id) {
                    let closed_tools = blocks.cancel_unfinished_tools();
                    let trailing_output = blocks.has_output_since_last_user_turn();
                    blocks.clear_active_user_turns();
                    has_assistant_or_tools || tool_count > 0 || closed_tools > 0 || trailing_output
                } else {
                    has_assistant_or_tools || tool_count > 0
                };
            if elapsed_ms >= 200 || has_turn_activity {
                app.thread_store
                    .thread_blocks
                    .entry(thread_id.clone())
                    .or_default()
                    .push_turn_cancelled(stop_reason, elapsed_ms);
            }
            let has_persistent_error = app
                .status_notice()
                .is_some_and(|n| n.kind == StatusNoticeKind::Error && n.expires_at.is_none());
            if !has_persistent_error || notice_is_cancelling_this_thread || foreground_local_cancel
            {
                let thread_label = app.display_title_for(&thread_id, &thread_id);
                app.set_typed_notice(
                    StatusNoticeKind::Warning,
                    format!("⊘ Cancelled [{thread_label}]"),
                    Some(DEFAULT_TOAST_TTL),
                );
            }
            app.thread_store
                .thread_statuses
                .insert(thread_id.clone(), "idle".to_string());
            with_thread_transcript_mut(app, &thread_id, ensure_paragraph_break);
            sync_thread_blocks_md(app, &thread_id);
            sync_anchors_or_background_tree(app, &thread_id);
        }
        TuiEngineEvent::PermissionRequested {
            request_id,
            description,
            thread_id,
            tool_name,
            options,
        } => {
            let is_background = thread_id
                .as_deref()
                .is_some_and(|tid| tid != app.thread_store.active_thread_id);
            if is_background {
                if let Some(ref tid) = thread_id {
                    app.mark_unread_badge(tid, UnreadBadge::Attention);
                }
            }
            let notify_body =
                if app.dopamine.desktop_notifications && !app.interaction.terminal_focused {
                    let target = thread_id
                        .as_deref()
                        .map(|tid| app.display_title_for(tid, tid))
                        .unwrap_or_else(|| "Agent".to_string());
                    let detail = tool_name
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or(description.as_str());
                    Some(format!("{target}: {detail}"))
                } else {
                    None
                };
            let perm_meta = app.resolve_permission_context_meta(thread_id.as_deref());
            app.push_permission_with_meta(
                PendingPermission {
                    request_id,
                    description,
                    thread_id,
                    tool_name,
                    options,
                    selected_idx: 0,
                },
                perm_meta,
            );
            if is_background {
                crate::app::render_cache::ring_terminal_bell_if_tty();
            }
            if let Some(body) = notify_body {
                if let Some(seq) = app
                    .services
                    .terminal
                    .encode_notification("Grein · Permission", &body)
                {
                    write_terminal_escape_if_tty(&seq);
                }
            }
        }
        TuiEngineEvent::ThreadStatusChanged { thread_id, status } => {
            if matches!(status.as_str(), "idle" | "error") {
                super::flush_thread_stream_reveal(app, &thread_id);
                app.clear_stale_cancelling_for_status(&thread_id, &status);
                app.thread_store
                    .streaming_assistant_threads
                    .remove(&thread_id);
                app.thread_store.thread_active_tool.remove(&thread_id);
                app.thread_store.thread_active_tools.remove(&thread_id);
                app.thread_store.thread_turn_started_ms.remove(&thread_id);
                app.thread_store
                    .thread_last_acp_activity_ms
                    .remove(&thread_id);
                app.thread_store.thread_thoughts.remove(&thread_id);
                app.dopamine.turn_metrics.clear_thread(&thread_id);
                if let Some(blocks) = app.thread_store.thread_blocks.get_mut(&thread_id) {
                    blocks.clear_active_user_turns();
                }
            } else if matches!(status.as_str(), "streaming" | "executing" | "thinking") {
                app.thread_store
                    .thread_turn_started_ms
                    .entry(thread_id.clone())
                    .or_insert_with(now_epoch_ms);
            }
            if thread_id != app.thread_store.active_thread_id
                && matches!(
                    status.as_str(),
                    "error" | "permission" | "permission_required"
                )
            {
                app.mark_unread_badge(&thread_id, UnreadBadge::Attention);
            }
            app.thread_store.thread_statuses.insert(thread_id, status);
        }
        TuiEngineEvent::PtyScreenUpdated {
            thread_id,
            snapshot,
        } => {
            if !snapshot.exited {
                app.touch_thread_activity(&thread_id);
            }
            if snapshot.exited {
                app.thread_store
                    .pty_exit_codes
                    .insert(thread_id.clone(), snapshot.exit_code);
                let status = if snapshot.exit_code.is_some_and(|c| c != 0) {
                    "error"
                } else {
                    "idle"
                };
                app.thread_store
                    .thread_statuses
                    .insert(thread_id.clone(), status.to_string());
            } else {
                let was_exited = app.thread_store.pty_exit_codes.remove(&thread_id).is_some()
                    || app
                        .thread_store
                        .pty_screens
                        .get(&thread_id)
                        .is_some_and(|s| s.exited);
                if was_exited {
                    app.thread_store
                        .thread_statuses
                        .insert(thread_id.clone(), "idle".to_string());
                }
            }
            app.thread_store.pty_screens.insert(thread_id, snapshot);
        }
        TuiEngineEvent::PtyExited {
            thread_id,
            exit_code,
        } => {
            app.thread_store
                .pty_exit_codes
                .insert(thread_id.clone(), exit_code);
            if let Some(snap) = app.thread_store.pty_screens.get_mut(&thread_id) {
                snap.exited = true;
                snap.exit_code = exit_code;
            }
            let status = if exit_code.is_some_and(|c| c != 0) {
                "error"
            } else {
                "idle"
            };
            app.thread_store
                .thread_statuses
                .insert(thread_id, status.to_string());
        }
        TuiEngineEvent::PlanUpdated { thread_id, entries } => {
            if entries.is_empty() {
                app.thread_store.thread_plans.remove(&thread_id);
                app.thread_store.thread_plan_collapsed.remove(&thread_id);
            } else {
                let has_active_step = entries.iter().any(|e| {
                    matches!(
                        e.status,
                        PlanEntryStatus::InProgress | PlanEntryStatus::Pending
                    )
                });
                app.thread_store
                    .thread_plans
                    .insert(thread_id.clone(), entries);
                app.thread_store
                    .thread_plan_collapsed
                    .insert(thread_id, !has_active_step);
            }
        }
        TuiEngineEvent::DaemonDisconnected { reason } => {
            crate::runner::handle_daemon_disconnected(app, reason);
        }
        TuiEngineEvent::DaemonReconnected => {
            crate::runner::handle_daemon_reconnected(app);
        }
        TuiEngineEvent::ThreadError { thread_id, message } => {
            let already_recorded = app
                .thread_store
                .thread_statuses
                .get(&thread_id)
                .map(String::as_str)
                == Some("error")
                && app
                    .thread_store
                    .thread_blocks
                    .get(&thread_id)
                    .and_then(|tb| tb.blocks.last())
                    .is_some_and(|blk| {
                        matches!(blk, TranscriptBlock::ErrorNotice { message: m } if m == &message)
                    });
            app.thread_store
                .streaming_assistant_threads
                .remove(&thread_id);
            app.thread_store.thread_thoughts.remove(&thread_id);
            app.thread_store.thread_active_tool.remove(&thread_id);
            app.thread_store.thread_active_tools.remove(&thread_id);
            app.thread_store.thread_turn_started_ms.remove(&thread_id);
            app.thread_store
                .thread_last_acp_activity_ms
                .remove(&thread_id);
            let removed_cancel = app.thread_store.cancelling_threads.remove(&thread_id);
            app.clear_cancelling_notice_for(&thread_id, removed_cancel.as_deref());
            app.purge_permissions_for_thread(&thread_id);
            app.dopamine.turn_metrics.clear_thread(&thread_id);
            if let Some(blocks) = app.thread_store.thread_blocks.get_mut(&thread_id) {
                blocks.clear_active_user_turns();
            }
            app.thread_store
                .thread_statuses
                .insert(thread_id.clone(), "error".to_string());
            if !already_recorded {
                with_thread_transcript_mut(app, &thread_id, |buf| {
                    ensure_paragraph_break(buf);
                    buf.push_str(&format!("Error: {message}\n\n"));
                });
                app.thread_store
                    .thread_blocks
                    .entry(thread_id.clone())
                    .or_default()
                    .push_error(message.clone());
                sync_thread_blocks_md(app, &thread_id);
            }
            if thread_id == app.thread_store.active_thread_id {
                app.set_persistent_notice(format!("Error: {message}"));
                app.sync_anchors();
            } else {
                app.mark_unread_badge(&thread_id, UnreadBadge::Attention);
            }
        }
        TuiEngineEvent::Error { message } => {
            let active = app.thread_store.active_thread_id.clone();
            app.set_persistent_notice(format!("Error: {message}"));
            app.thread_store.streaming_assistant_threads.remove(&active);
            app.thread_store.thread_thoughts.remove(&active);
            app.thread_store.thread_active_tool.remove(&active);
            app.thread_store.thread_active_tools.remove(&active);
            app.thread_store.thread_turn_started_ms.remove(&active);
            app.thread_store.thread_last_acp_activity_ms.remove(&active);
            app.thread_store.cancelling_threads.remove(&active);
            app.dopamine.turn_metrics.clear_thread(&active);
            if let Some(blocks) = app.thread_store.thread_blocks.get_mut(&active) {
                blocks.clear_active_user_turns();
            }
            app.thread_store
                .thread_statuses
                .insert(active.clone(), "error".to_string());
            with_thread_transcript_mut(app, &active, |buf| {
                ensure_paragraph_break(buf);
                buf.push_str(&format!("Error: {message}\n\n"));
            });
            app.thread_store
                .thread_blocks
                .entry(active.clone())
                .or_default()
                .push_error(message);
            sync_thread_blocks_md(app, &active);
            app.sync_anchors();
        }
        _ => {}
    }
}

#[cfg(test)]
#[path = "engine_events_turn_tests.rs"]
mod tests;
