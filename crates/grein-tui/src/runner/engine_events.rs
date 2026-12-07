#[path = "engine_events_hydrate.rs"]
mod hydrate;

pub use hydrate::apply_hydrated_session;
pub(in crate::runner) use hydrate::apply_resumed_thread;

use crate::app::{
    find_config_option, normalize_custom_name, write_terminal_escape_if_tty, ActiveToolActivity,
    App, AppAction, FocusedPane, PendingPermission, SidebarView, ThreadItem, UnreadBadge,
};
use crate::engine_port::{PlanEntryStatus, ThreadMeta, TuiEngineEvent};

use super::transcript_sync::{
    build_blocks_from_turns, ensure_paragraph_break, format_tool_result, now_epoch_ms,
    parse_anchors_for_transcript, strip_trailing_shell_stub, sync_thread_blocks_md,
    with_thread_transcript_mut, ASSISTANT_HEADER,
};
use super::tree_order::rebuild_tree_nodes;

/// Folds a streamed engine event into the app state.
pub fn apply_engine_event(app: &mut App, event: TuiEngineEvent) {
    match event {
        TuiEngineEvent::StreamChunk { thread_id, content } => {
            app.thread_thoughts.remove(&thread_id);
            app.thread_turn_started_ms
                .entry(thread_id.clone())
                .or_insert_with(now_epoch_ms);
            let base_ctx = app
                .thread_context_usage
                .get(&thread_id)
                .map_or(0, |u| u.used_tokens);
            app.dopamine
                .turn_metrics
                .record_turn_start_ctx(&thread_id, base_ctx);
            if !content.is_empty() {
                app.dopamine.turn_metrics.record_assistant_output(&thread_id);
            }
            app.thread_statuses
                .insert(thread_id.clone(), "streaming".to_string());
            let is_first = app.streaming_assistant_threads.insert(thread_id.clone());
            with_thread_transcript_mut(app, &thread_id, |buf| {
                if is_first {
                    ensure_paragraph_break(buf);
                    buf.push_str(ASSISTANT_HEADER);
                    buf.push('\n');
                }
                buf.push_str(&content);
            });
            app.thread_blocks
                .entry(thread_id.clone())
                .or_default()
                .append_assistant_chunk(&content);
            sync_thread_blocks_md(app, &thread_id);
        }
        TuiEngineEvent::ThoughtChunk { thread_id, content } => {
            app.thread_turn_started_ms
                .entry(thread_id.clone())
                .or_insert_with(now_epoch_ms);
            let is_executing = app
                .thread_statuses
                .get(&thread_id)
                .map(String::as_str)
                == Some("executing");
            if !is_executing {
                app.thread_statuses
                    .insert(thread_id.clone(), "thinking".to_string());
            }
            app.thread_thoughts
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
            app.thread_thoughts.remove(&thread_id);
            app.thread_turn_started_ms
                .entry(thread_id.clone())
                .or_insert_with(now_epoch_ms);
            let base_ctx = app
                .thread_context_usage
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
                .thread_active_tools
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
            app.thread_active_tool
                .insert(thread_id.clone(), Some(tool_name.clone()));
            app.thread_statuses
                .insert(thread_id.clone(), "executing".to_string());
            app.thread_blocks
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
            if let Some(ref call_id) = tool_call_id {
                app.dopamine
                    .turn_metrics
                    .record_tool_finished(&thread_id, call_id);
            }
            if let Some(tools) = app.thread_active_tools.get_mut(&thread_id) {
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
            if let Some(blocks) = app.thread_blocks.get_mut(&thread_id) {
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
            app.thread_thoughts.remove(&thread_id);
            if let Some(ref call_id) = tool_call_id {
                app.dopamine
                    .turn_metrics
                    .record_tool_finished(&thread_id, call_id);
            }
            if let Some(tools) = app.thread_active_tools.get_mut(&thread_id) {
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
                    app.thread_active_tools.remove(&thread_id);
                    app.thread_active_tool.remove(&thread_id);
                } else if let Some(last) = tools.last() {
                    app.thread_active_tool
                        .insert(thread_id.clone(), Some(last.tool_name.clone()));
                }
            } else {
                app.thread_active_tool.remove(&thread_id);
            }
            if app
                .thread_statuses
                .get(&thread_id)
                .map(String::as_str)
                == Some("executing")
                && !app.thread_active_tools.contains_key(&thread_id)
            {
                app.thread_statuses
                    .insert(thread_id.clone(), "streaming".to_string());
            }
            let _ = format_tool_result(&tool_name, "");
            app.thread_blocks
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
            app.thread_thoughts.remove(&thread_id);
            if let Some(name) = tool_name {
                app.thread_turn_started_ms
                    .entry(thread_id.clone())
                    .or_insert_with(now_epoch_ms);
                app.thread_active_tool.insert(thread_id.clone(), Some(name));
                app.thread_statuses
                    .insert(thread_id, "executing".to_string());
            } else {
                app.thread_active_tool.remove(&thread_id);
                if app
                    .thread_statuses
                    .get(&thread_id)
                    .map(String::as_str)
                    == Some("executing")
                {
                    app.thread_statuses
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
            app.thread_blocks
                .entry(thread_id.clone())
                .or_default()
                .complete_shell(&command, stdout, stderr, exit_code);
            sync_thread_blocks_md(app, &thread_id);
            app.thread_active_tool.remove(&thread_id);
            app.thread_turn_started_ms.remove(&thread_id);
            app.thread_statuses.insert(thread_id.clone(), "idle".to_string());
            if thread_id == app.active_thread_id {
                app.sync_anchors();
            }
        }
        TuiEngineEvent::ThreadCreated { thread } => {
            app.rename_prompt = None;
            let incoming_custom = normalize_custom_name(thread.custom_name.as_deref());
            if let Some(existing) = app.threads.iter_mut().find(|t| t.id == thread.id) {
                if !thread.title.trim().is_empty() {
                    existing.title = thread.title;
                }
                if incoming_custom.is_some() {
                    existing.custom_name = incoming_custom;
                }
                if thread.agent_provider.is_some() {
                    app.thread_meta
                        .entry(thread.id)
                        .and_modify(|m| m.agent_provider = thread.agent_provider.clone())
                        .or_insert_with(|| ThreadMeta {
                            thread_id: existing.id.clone(),
                            agent_provider: thread.agent_provider.clone(),
                            ..ThreadMeta::default()
                        });
                }
                rebuild_tree_nodes(app);
                return;
            }
            let transcript = hydrate::render_turns_md(&thread.turns);
            let blocks = build_blocks_from_turns(&thread.turns);
            let anchors = parse_anchors_for_transcript(&transcript);
            let new_id = thread.id.clone();
            app.thread_blocks_synced_md
                .insert(new_id.clone(), transcript.clone());
            app.thread_blocks.insert(new_id.clone(), blocks);
            app.thread_transcripts.insert(new_id.clone(), transcript);
            app.thread_statuses
                .entry(new_id.clone())
                .or_insert_with(|| "idle".to_string());
            if thread.agent_provider.is_some() {
                app.thread_meta
                    .entry(new_id.clone())
                    .and_modify(|m| m.agent_provider = thread.agent_provider.clone())
                    .or_insert_with(|| ThreadMeta {
                        thread_id: new_id.clone(),
                        agent_provider: thread.agent_provider.clone(),
                        ..ThreadMeta::default()
                    });
            }
            app.threads.push(ThreadItem {
                id: new_id.clone(),
                title: thread.title,
                custom_name: incoming_custom,
                anchors,
            });
            app.switch_thread(&new_id);
            app.sidebar_view = SidebarView::Grein;
            if app.is_terminal_thread(&new_id) {
                app.set_focus(FocusedPane::Terminal);
                app.maybe_request_pty_snapshot(&new_id);
            } else {
                app.set_focus(FocusedPane::Composer);
            }
        }
        TuiEngineEvent::ThreadTitleUpdated { thread_id, title } => {
            if let Some(thread) = app.threads.iter_mut().find(|t| t.id == thread_id) {
                thread.title = title;
            }
            rebuild_tree_nodes(app);
        }
        TuiEngineEvent::ThreadCustomNameUpdated {
            thread_id,
            custom_name,
        } => {
            let normalized = normalize_custom_name(custom_name.as_deref());
            if let Some(thread) = app.threads.iter_mut().find(|t| t.id == thread_id) {
                thread.custom_name = normalized.clone();
            }
            if let Some(meta) = app.thread_meta.get_mut(&thread_id) {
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
            app.thread_meta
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
                        app.thread_meta
                            .get(&thread_id)
                            .and_then(|m| m.git_branch.as_deref())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .unwrap_or_else(|| display_source.clone())
                    });
                let resolved_diff_stats = diff_stats.or_else(|| {
                    app.thread_meta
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
                app.thread_blocks
                    .entry(target_thread_id.clone())
                    .or_default()
                    .push_join_landmark(landmark_source, resolved_diff_stats, clean_summary);
                sync_thread_blocks_md(app, &target_thread_id);
                app.render_cache.invalidate();
                app.transcript_viewport_mut(&target_thread_id)
                    .scroll_to_bottom();
                if target_thread_id == app.active_thread_id {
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
            app.thread_meta.clear();
            for m in meta {
                if let Some(custom) = normalize_custom_name(m.custom_name.as_deref()) {
                    if let Some(t) = app.threads.iter_mut().find(|t| t.id == m.thread_id) {
                        t.custom_name = Some(custom);
                    }
                }
                app.thread_meta.insert(m.thread_id.clone(), m);
            }
            let active = app.active_thread_id.clone();
            app.unfold_ancestors_for(&active);
            rebuild_tree_nodes(app);
            app.sync_focus_for_active_thread();
            app.maybe_request_pty_snapshot(&active);
            app.maybe_queue_terminal_resize();
            let active_is_agent =
                !app.is_terminal_thread(&active) && !app.is_group_thread(&active);
            if active_is_agent {
                let new_cwd = app.effective_thread_cwd(&active);
                if new_cwd != app.last_autocomplete_cwd {
                    app.last_autocomplete_cwd = new_cwd.clone();
                    app.pending_actions
                        .push_back(AppAction::FetchAutocompleteContext { cwd: new_cwd });
                }
            }
        }
        TuiEngineEvent::ThreadDeleted {
            thread_id,
            next_active_thread_id,
        } => {
            app.threads.retain(|t| t.id != thread_id);
            app.thread_transcripts.remove(&thread_id);
            app.thread_blocks.remove(&thread_id);
            app.thread_blocks_synced_md.remove(&thread_id);
            app.thread_statuses.remove(&thread_id);
            app.streaming_assistant_threads.remove(&thread_id);
            app.thread_thoughts.remove(&thread_id);
            app.thread_viewports.remove(&thread_id);
            app.thread_drafts.remove(&thread_id);
            app.thread_pending_attachments.remove(&thread_id);
            app.thread_meta.remove(&thread_id);
            app.thread_subagents.remove(&thread_id);
            app.thread_agent_meta.remove(&thread_id);
            app.thread_context_usage.remove(&thread_id);
            app.thread_config_options.remove(&thread_id);
            app.thread_commands.remove(&thread_id);
            app.thread_active_tool.remove(&thread_id);
            app.thread_plans.remove(&thread_id);
            app.thread_plan_collapsed.remove(&thread_id);
            app.thread_active_tools.remove(&thread_id);
            app.thread_turn_started_ms.remove(&thread_id);
            app.pty_screens.remove(&thread_id);
            app.pty_exit_codes.remove(&thread_id);
            app.last_pty_sizes.remove(&thread_id);
            app.collapsed_threads.remove(&thread_id);
            app.tree_has_children.remove(&thread_id);
            app.tree_hidden_counts.remove(&thread_id);
            app.last_visited_child.remove(&thread_id);
            app.last_visited_child.retain(|_, v| v != &thread_id);
            app.split.remove_thread(&thread_id);
            app.clear_unread_badge(&thread_id);
            app.dopamine.turn_metrics.clear_thread(&thread_id);
            if app
                .config_picker
                .as_ref()
                .is_some_and(|p| p.thread_id == thread_id)
            {
                app.config_picker = None;
            }
            if app
                .pending_profile_enter
                .as_ref()
                .is_some_and(|p| p.target_thread_id == thread_id)
            {
                app.pending_profile_enter = None;
            }
            if app
                .pending_thread_delete
                .as_ref()
                .is_some_and(|p| p.thread_id == thread_id)
            {
                app.pending_thread_delete = None;
            }
            if app
                .agent_picker
                .as_ref()
                .is_some_and(|p| p.target_thread_id == thread_id)
            {
                app.agent_picker = None;
            }
            if app
                .session_picker
                .as_ref()
                .is_some_and(|p| p.thread_id == thread_id)
            {
                app.session_picker = None;
            }
            if app
                .pin_slot_picker
                .as_ref()
                .is_some_and(|p| p.target_thread_id == thread_id)
            {
                app.pin_slot_picker = None;
            }
            app.clear_status_notice();

            if app.active_thread_id == thread_id
                || !app.threads.iter().any(|t| t.id == app.active_thread_id)
            {
                let target = if !next_active_thread_id.is_empty()
                    && app.threads.iter().any(|t| t.id == next_active_thread_id)
                {
                    next_active_thread_id
                } else {
                    app.threads
                        .first()
                        .map(|t| t.id.clone())
                        .unwrap_or_default()
                };
                app.active_thread_id = target;
                let active_after_delete = app.active_thread_id.clone();
                app.clear_unread_badge(&active_after_delete);
                app.input_buffer = app
                    .thread_drafts
                    .get(&app.active_thread_id)
                    .cloned()
                    .unwrap_or_default();
                app.cursor_position = app.input_buffer.len();
                app.pending_attachments = app
                    .thread_pending_attachments
                    .remove(&app.active_thread_id)
                    .unwrap_or_default();
                app.active_transcript_md = app
                    .thread_transcripts
                    .get(&app.active_thread_id)
                    .cloned()
                    .unwrap_or_default();
                app.thread_viewports
                    .entry(app.active_thread_id.clone())
                    .or_default();
            }

            let active_for_unfold = app.active_thread_id.clone();
            if !active_for_unfold.is_empty() {
                app.split.sync_active_selection(active_for_unfold.clone());
            }
            app.unfold_ancestors_for(&active_for_unfold);
            rebuild_tree_nodes(app);
            app.select_active_thread_in_tree();
            app.sync_focus_for_active_thread();
            app.composer_completion_dismissed = false;
            app.sync_composer_completion();
            let active = app.active_thread_id.clone();
            app.maybe_request_pty_snapshot(&active);
        }
        TuiEngineEvent::AgentMetaUpdated {
            thread_id,
            model,
            mode,
            effort,
        } => {
            if model.is_none() && mode.is_none() && effort.is_none() {
                app.thread_agent_meta.remove(&thread_id);
            } else {
                let entry = app.thread_agent_meta.entry(thread_id).or_default();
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
                app.thread_config_options.remove(&thread_id);
                if app
                    .config_picker
                    .as_ref()
                    .is_some_and(|p| p.thread_id == thread_id)
                {
                    app.config_picker = None;
                }
                return;
            }
            app.sync_agent_meta_from_config_options(&thread_id, &config_options);
            if let Some(ref mut picker) = app.config_picker {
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
            app.thread_config_options.insert(thread_id, config_options);
        }
        TuiEngineEvent::AgentCommandsUpdated {
            thread_id,
            commands,
        } => {
            let is_active = thread_id == app.active_thread_id;
            if commands.is_empty() {
                app.thread_commands.remove(&thread_id);
            } else {
                app.thread_commands.insert(thread_id, commands);
            }
            if is_active {
                app.sync_composer_completion();
            }
        }
        TuiEngineEvent::ContextUsageUpdated { thread_id, usage } => {
            if usage.window_tokens > 0 {
                app.thread_context_usage.insert(thread_id, usage);
            } else if usage.used_tokens > 0 {
                let window_tokens = app
                    .thread_context_usage
                    .get(&thread_id)
                    .map_or(0, |prev| prev.window_tokens);
                if window_tokens > 0 {
                    app.thread_context_usage.insert(
                        thread_id,
                        grein_core::port::dto::ContextUsage::new(usage.used_tokens, window_tokens),
                    );
                }
            } else {
                app.thread_context_usage.remove(&thread_id);
            }
        }
        TuiEngineEvent::SubagentUpdated {
            thread_id,
            subagent,
        } => {
            let list = app.thread_subagents.entry(thread_id).or_default();
            if let Some(existing) = list.iter_mut().find(|s| s.id == subagent.id) {
                *existing = subagent;
            } else {
                list.push(subagent);
            }
        }
        TuiEngineEvent::SubagentRemoved {
            thread_id,
            subagent_id,
        } => {
            if let Some(list) = app.thread_subagents.get_mut(&thread_id) {
                list.retain(|s| s.id != subagent_id);
                if list.is_empty() {
                    app.thread_subagents.remove(&thread_id);
                }
            }
        }
        TuiEngineEvent::TurnCompleted {
            thread_id,
            billed_tokens,
        } => {
            app.streaming_assistant_threads.remove(&thread_id);
            app.thread_thoughts.remove(&thread_id);
            app.thread_active_tool.remove(&thread_id);
            app.thread_active_tools.remove(&thread_id);
            let (tool_count, start_ctx_opt, has_assistant_or_tools) =
                app.dopamine.turn_metrics.finish_turn(&thread_id);
            let end_ctx = app
                .thread_context_usage
                .get(&thread_id)
                .map(|u| u.used_tokens);
            let ctx_delta_tokens = match (start_ctx_opt, end_ctx) {
                (Some(start), Some(end)) if end > start => Some(end - start),
                _ => None,
            };
            let started_ms = app.thread_turn_started_ms.remove(&thread_id);
            let is_background = thread_id != app.active_thread_id;
            let elapsed_ms_opt = started_ms
                .filter(|&s| s > 0)
                .map(|start| now_epoch_ms().saturating_sub(start));
            let elapsed_ms = elapsed_ms_opt.unwrap_or(0);
            if has_assistant_or_tools
                && (elapsed_ms >= 500
                    || tool_count > 0
                    || billed_tokens.is_some_and(|b| b > 0))
            {
                app.thread_blocks
                    .entry(thread_id.clone())
                    .or_default()
                    .push_turn_receipt(elapsed_ms, tool_count, ctx_delta_tokens, billed_tokens);
            }
            if let Some(elapsed_ms) = elapsed_ms_opt {
                if elapsed_ms >= 500
                    && (app.status_notice.is_none() || app.toast.expires_at.is_some())
                {
                    app.set_positive_toast(crate::app::format_done_toast(elapsed_ms));
                }
            }
            if is_background {
                crate::app::render_cache::ring_terminal_bell_if_tty();
                app.mark_unread_badge(&thread_id, UnreadBadge::Completed);
            }
            if app.dopamine.desktop_notifications
                && !app.terminal_focused
                && elapsed_ms_opt.is_some_and(|ms| ms >= 10_000)
            {
                let elapsed_s = elapsed_ms_opt.unwrap_or(0) / 1000;
                let thread_label = app.display_title_for(&thread_id, &thread_id);
                let body = format!("{thread_label} finished ({elapsed_s}s)");
                if let Some(seq) = app.services.terminal.encode_notification("Grein", &body) {
                    write_terminal_escape_if_tty(&seq);
                }
            }
            if let Some(entries) = app.thread_plans.get(&thread_id) {
                let has_active_step = entries.iter().any(|e| {
                    matches!(
                        e.status,
                        PlanEntryStatus::InProgress | PlanEntryStatus::Pending
                    )
                });
                if !has_active_step {
                    app.thread_plan_collapsed.insert(thread_id.clone(), true);
                }
            }
            app.thread_statuses
                .insert(thread_id.clone(), "idle".to_string());
            with_thread_transcript_mut(app, &thread_id, ensure_paragraph_break);
            sync_thread_blocks_md(app, &thread_id);
            if thread_id == app.active_thread_id {
                app.sync_anchors();
            } else {
                let anchors = app
                    .thread_transcripts
                    .get(&thread_id)
                    .map(|t| parse_anchors_for_transcript(t))
                    .unwrap_or_default();
                if let Some(thread) = app.threads.iter_mut().find(|t| t.id == thread_id) {
                    thread.anchors = anchors;
                }
                rebuild_tree_nodes(app);
            }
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
                .is_some_and(|tid| tid != app.active_thread_id);
            if is_background {
                if let Some(ref tid) = thread_id {
                    app.mark_unread_badge(tid, UnreadBadge::Attention);
                }
            }
            let notify_body = if app.dopamine.desktop_notifications && !app.terminal_focused {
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
            app.push_permission(PendingPermission {
                request_id,
                description,
                thread_id,
                tool_name,
                options,
                selected_idx: 0,
            });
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
                app.thread_active_tool.remove(&thread_id);
                app.thread_active_tools.remove(&thread_id);
                app.thread_turn_started_ms.remove(&thread_id);
                app.thread_thoughts.remove(&thread_id);
                app.dopamine.turn_metrics.clear_thread(&thread_id);
            } else if matches!(status.as_str(), "streaming" | "executing" | "thinking") {
                app.thread_turn_started_ms
                    .entry(thread_id.clone())
                    .or_insert_with(now_epoch_ms);
            }
            if thread_id != app.active_thread_id
                && matches!(
                    status.as_str(),
                    "error" | "permission" | "permission_required"
                )
            {
                app.mark_unread_badge(&thread_id, UnreadBadge::Attention);
            }
            app.thread_statuses.insert(thread_id, status);
        }
        TuiEngineEvent::PtyScreenUpdated { thread_id, snapshot } => {
            if snapshot.exited {
                app.pty_exit_codes
                    .insert(thread_id.clone(), snapshot.exit_code);
                let status = if snapshot.exit_code.is_some_and(|c| c != 0) {
                    "error"
                } else {
                    "idle"
                };
                app.thread_statuses
                    .insert(thread_id.clone(), status.to_string());
            } else {
                let was_exited = app.pty_exit_codes.remove(&thread_id).is_some()
                    || app.pty_screens.get(&thread_id).is_some_and(|s| s.exited);
                if was_exited {
                    app.thread_statuses
                        .insert(thread_id.clone(), "idle".to_string());
                }
            }
            app.pty_screens.insert(thread_id, snapshot);
        }
        TuiEngineEvent::PtyExited {
            thread_id,
            exit_code,
        } => {
            app.pty_exit_codes.insert(thread_id.clone(), exit_code);
            if let Some(snap) = app.pty_screens.get_mut(&thread_id) {
                snap.exited = true;
                snap.exit_code = exit_code;
            }
            let status = if exit_code.is_some_and(|c| c != 0) {
                "error"
            } else {
                "idle"
            };
            app.thread_statuses.insert(thread_id, status.to_string());
        }
        TuiEngineEvent::PlanUpdated { thread_id, entries } => {
            if entries.is_empty() {
                app.thread_plans.remove(&thread_id);
                app.thread_plan_collapsed.remove(&thread_id);
            } else {
                let has_active_step = entries.iter().any(|e| {
                    matches!(
                        e.status,
                        PlanEntryStatus::InProgress | PlanEntryStatus::Pending
                    )
                });
                app.thread_plans.insert(thread_id.clone(), entries);
                app.thread_plan_collapsed
                    .insert(thread_id, !has_active_step);
            }
        }
        TuiEngineEvent::DaemonDisconnected { reason } => {
            crate::runner::handle_daemon_disconnected(app, reason);
        }
        TuiEngineEvent::DaemonReconnected => {
            crate::runner::handle_daemon_reconnected(app);
        }
        TuiEngineEvent::Error { message } => {
            let active = app.active_thread_id.clone();
            app.set_persistent_notice(format!("Error: {message}"));
            app.streaming_assistant_threads.remove(&active);
            app.thread_thoughts.remove(&active);
            app.thread_active_tool.remove(&active);
            app.thread_active_tools.remove(&active);
            app.thread_turn_started_ms.remove(&active);
            app.dopamine.turn_metrics.clear_thread(&active);
            app.thread_statuses
                .insert(active.clone(), "error".to_string());
            with_thread_transcript_mut(app, &active, |buf| {
                ensure_paragraph_break(buf);
                buf.push_str(&format!("Error: {message}\n\n"));
            });
            app.thread_blocks
                .entry(active.clone())
                .or_default()
                .push_error(message);
            sync_thread_blocks_md(app, &active);
            app.sync_anchors();
        }
    }
}

#[cfg(test)]
#[path = "engine_events_tests.rs"]
mod tests;
