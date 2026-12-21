use std::collections::HashMap;
use std::sync::Arc;

use grein_core::port::dto::{
    EngineStreamEvent, PlanEntry, SubagentSnapshot, SubagentStatus, SubagentTranscriptEntry,
    SubagentTranscriptEntryKind,
};
use serde_json::Value;

use crate::subagent_watch::SubagentObserverPort;

#[path = "listener_subagent_stream.rs"]
mod stream;

use super::super::types::{
    extract_subagent_role, extract_subagent_type, extract_tool_call_summary_with_raw_input,
    now_epoch_ms, truncate_chars_with_ellipsis,
};
use super::task_tracker::ClaudeTaskTracker;
use super::{EngineRuntime, SubagentOrigin, TrackedLayer1Subagent};

pub(super) struct ListenerToolContext<'a> {
    pub(super) runtime: &'a Arc<EngineRuntime>,
    pub(super) observer: &'a dyn SubagentObserverPort,
    pub(super) thread_id: &'a str,
    pub(super) session_id: &'a str,
    pub(super) solicited_in_flight: bool,
    pub(super) solicited_turn_seq: u64,
    pub(super) wakeup_seq: u64,
}

pub(super) struct ToolCallInput {
    pub(super) tool_call_id: String,
    pub(super) name: String,
    pub(super) title: String,
    pub(super) args: Value,
    pub(super) claude_tool_name: Option<String>,
    pub(super) raw_input: Option<Value>,
    pub(super) parent_tool_use_id: Option<String>,
}

pub(super) struct ToolCallUpdateInput {
    pub(super) tool_call_id: String,
    pub(super) name: String,
    pub(super) title: Option<String>,
    pub(super) status: String,
    pub(super) output: String,
    pub(super) claude_tool_name: Option<String>,
    pub(super) raw_input: Option<Value>,
    pub(super) parent_tool_use_id: Option<String>,
}

pub(super) struct ListenerToolTracker {
    active_tool_names: HashMap<String, String>,
    active_claude_tool_names: HashMap<String, String>,
    child_tool_names: HashMap<String, String>,
    active_subagents: HashMap<String, TrackedLayer1Subagent>,
    last_active_seq: HashMap<String, (u64, u64)>,
    task_tracker: ClaudeTaskTracker,
}

impl ListenerToolTracker {
    pub(super) fn new() -> Self {
        Self {
            active_tool_names: HashMap::new(),
            active_claude_tool_names: HashMap::new(),
            child_tool_names: HashMap::new(),
            active_subagents: HashMap::new(),
            last_active_seq: HashMap::new(),
            task_tracker: ClaudeTaskTracker::default(),
        }
    }

    pub(super) fn on_start_solicited(
        &mut self,
        runtime: &EngineRuntime,
        observer: &dyn SubagentObserverPort,
        thread_id: &str,
    ) {
        self.task_tracker.clear_if_no_active();
        let stale_ids: Vec<String> = self
            .active_subagents
            .keys()
            .filter(|id| !Self::is_running_anywhere(runtime, observer, thread_id, id))
            .cloned()
            .collect();
        for id in stale_ids {
            self.active_subagents.remove(&id);
            self.last_active_seq.remove(&id);
        }
    }

    fn is_running_anywhere(
        runtime: &EngineRuntime,
        observer: &dyn SubagentObserverPort,
        thread_id: &str,
        subagent_id: &str,
    ) -> bool {
        runtime.layer1_subagent_status(thread_id, subagent_id) == Some(SubagentStatus::Running)
            || observer.subagent_status(thread_id, subagent_id) == Some(SubagentStatus::Running)
    }

    pub(super) fn handle_tool_call(&mut self, ctx: &ListenerToolContext<'_>, ev: ToolCallInput) {
        let claude_name = normalize_non_empty(ev.claude_tool_name.as_deref());
        if let Some(pid) = normalize_non_empty(ev.parent_tool_use_id.as_deref()) {
            self.handle_child_tool_call(ctx, &pid, ev, claude_name.as_deref());
            return;
        }

        if !ev.tool_call_id.is_empty() {
            if let Some(cn) = &claude_name {
                self.active_claude_tool_names
                    .insert(ev.tool_call_id.clone(), cn.clone());
            }
        }
        let tool_name = resolve_tool_name(&ev.name, claude_name.as_deref(), &ev.title);
        self.active_tool_names
            .insert(ev.tool_call_id.clone(), tool_name.clone());
        let summary = extract_tool_call_summary_with_raw_input(
            &tool_name,
            &ev.title,
            ev.raw_input.as_ref(),
            &ev.args,
        );
        ctx.runtime.span_collector.note_tool_metadata(ctx.thread_id, &ev.tool_call_id, ev.raw_input.as_ref(), &ev.args);
        ctx.runtime.emit_tui(EngineStreamEvent::ToolInvoked {
            thread_id: ctx.thread_id.to_string(),
            tool_name: tool_name.clone(),
            tool_call_id: (!ev.tool_call_id.is_empty()).then(|| ev.tool_call_id.clone()),
            summary,
            started_at_ms: Some(now_epoch_ms()),
        });
        ctx.runtime.emit_tui(EngineStreamEvent::ToolActivityUpdated {
            thread_id: ctx.thread_id.to_string(),
            tool_name: Some(tool_name.clone()),
        });

        if let Some(entries) = self.task_tracker.handle_tool_call(
            &ev.tool_call_id,
            &tool_name,
            claude_name.as_deref(),
            ev.raw_input.as_ref(),
            &ev.args,
        ) {
            sync_session_plan_entries(ctx.runtime, ctx.thread_id, ctx.session_id, entries);
        }

        let is_invoke_subagent = ev.name == "invoke_subagent"
            || ev.name.contains("invoke_subagent")
            || tool_name.contains("invoke_subagent");
        let is_claude_subagent = !is_invoke_subagent
            && matches!(
                claude_name.as_deref().unwrap_or(tool_name.as_str()),
                "Agent" | "Task"
            );
        if is_invoke_subagent || is_claude_subagent {
            let effective_args = ev
                .raw_input
                .as_ref()
                .filter(|v| !v.is_null())
                .unwrap_or(&ev.args);
            let run_in_background = effective_args
                .get("run_in_background")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let origin = if is_invoke_subagent {
                SubagentOrigin::InvokeSubagent
            } else {
                SubagentOrigin::ClaudeAgent
            };
            let snap = SubagentSnapshot {
                id: ev.tool_call_id.clone(),
                role: extract_subagent_role(effective_args, &ev.title),
                agent_type: extract_subagent_type(effective_args),
                model: None,
                activity: Some("running".to_string()),
                status: SubagentStatus::Running,
                started_at_ms: now_epoch_ms(),
                completed_at_ms: None,
            };
            self.last_active_seq.insert(
                ev.tool_call_id.clone(),
                (ctx.solicited_turn_seq, ctx.wakeup_seq),
            );
            self.active_subagents.insert(
                ev.tool_call_id.clone(),
                TrackedLayer1Subagent {
                    snapshot: snap.clone(),
                    origin,
                    run_in_background,
                    launched_turn_seq: ctx.solicited_turn_seq,
                    launched_unsolicited: !ctx.solicited_in_flight,
                    launched_wakeup_seq: ctx.wakeup_seq,
                },
            );
            ctx.runtime.emit_tui(EngineStreamEvent::SubagentUpdated {
                thread_id: ctx.thread_id.to_string(),
                subagent: snap.clone(),
            });
            ctx.runtime.record_layer1_subagent(ctx.thread_id, snap.clone());
            if is_invoke_subagent || ctx.observer.accepts_claude_subagents() {
                ctx.observer.register_subagent(ctx.thread_id, snap.clone());
            }
            stream::record_subagent_initial_prompt(ctx, &snap, effective_args, &ev.title);
        }
    }

    pub(super) fn handle_tool_call_update(
        &mut self,
        ctx: &ListenerToolContext<'_>,
        ev: ToolCallUpdateInput,
    ) {
        let is_done =
            ev.status.eq_ignore_ascii_case("completed") || ev.status.eq_ignore_ascii_case("done");
        let is_failed = is_failed_or_cancelled_tool_status(&ev.status);

        if let Some(pid) = normalize_non_empty(ev.parent_tool_use_id.as_deref()) {
            self.handle_child_tool_call_update(ctx, &pid, ev, is_done, is_failed);
            return;
        }

        let claude_name = normalize_non_empty(ev.claude_tool_name.as_deref()).or_else(|| {
            if is_done || is_failed {
                self.active_claude_tool_names.remove(&ev.tool_call_id)
            } else {
                self.active_claude_tool_names
                    .get(&ev.tool_call_id)
                    .cloned()
            }
        });

        let resolved_name = if is_done || is_failed {
            self.finish_parent_tool_call(ctx, &ev, claude_name.as_deref(), is_done, is_failed)
        } else {
            self.progress_parent_tool_call(ctx, &ev, claude_name.as_deref())
        };

        if let Some(entries) = self.task_tracker.handle_tool_update(
            &ev.tool_call_id,
            &resolved_name,
            claude_name.as_deref(),
            ev.raw_input.as_ref(),
            is_failed,
        ) {
            sync_session_plan_entries(ctx.runtime, ctx.thread_id, ctx.session_id, entries);
        }
    }

    pub(super) fn finalize_eligible_subagents(
        &mut self,
        runtime: &Arc<EngineRuntime>,
        observer: &dyn SubagentObserverPort,
        thread_id: &str,
        current_turn_seq: u64,
        current_wakeup_seq: u64,
        is_unsolicited: bool,
    ) {
        let eligible_ids: Vec<String> = self
            .active_subagents
            .iter()
            .filter(|(id, sa)| {
                let (last_turn, last_wakeup) = self
                    .last_active_seq
                    .get(*id)
                    .copied()
                    .unwrap_or((sa.launched_turn_seq, sa.launched_wakeup_seq));
                if is_unsolicited {
                    !(sa.launched_unsolicited && sa.launched_wakeup_seq == current_wakeup_seq)
                        && last_wakeup != current_wakeup_seq
                } else {
                    (sa.launched_unsolicited || sa.launched_turn_seq < current_turn_seq)
                        && last_turn < current_turn_seq
                }
            })
            .map(|(id, _)| id.clone())
            .collect();

        if eligible_ids.is_empty() {
            return;
        }
        if eligible_ids.iter().any(|id| {
            self.active_subagents.get(id).is_some_and(|sa| {
                sa.origin == SubagentOrigin::InvokeSubagent
                    || (sa.origin == SubagentOrigin::ClaudeAgent
                        && sa.run_in_background
                        && observer.accepts_claude_subagents())
            })
        }) {
            observer.poll_now();
        }

        for id in eligible_ids {
            let Some((origin, run_in_background)) = self
                .active_subagents
                .get(&id)
                .map(|sa| (sa.origin, sa.run_in_background))
            else {
                continue;
            };
            match origin {
                SubagentOrigin::InvokeSubagent => match observer.subagent_status(thread_id, &id) {
                    Some(SubagentStatus::Completed | SubagentStatus::Failed) => {
                        self.active_subagents.remove(&id);
                        self.last_active_seq.remove(&id);
                    }
                    None => self.complete_layer1_subagent_if_not_terminal(
                        runtime,
                        observer,
                        thread_id,
                        &id,
                    ),
                    Some(SubagentStatus::Running) => {
                        if !observer.is_confirmed_running(thread_id, &id) {
                            observer.mark_terminal(
                                thread_id,
                                &id,
                                SubagentStatus::Completed,
                                Some("done".to_string()),
                            );
                            self.active_subagents.remove(&id);
                            self.last_active_seq.remove(&id);
                        }
                    }
                },
                SubagentOrigin::ClaudeAgent => {
                    if run_in_background && observer.accepts_claude_subagents() {
                        match observer.subagent_status(thread_id, &id) {
                            Some(SubagentStatus::Completed | SubagentStatus::Failed) => {
                                self.active_subagents.remove(&id);
                                self.last_active_seq.remove(&id);
                            }
                            Some(SubagentStatus::Running)
                                if observer.is_confirmed_running(thread_id, &id) => {}
                            _ => self.complete_layer1_subagent_if_not_terminal(
                                runtime,
                                observer,
                                thread_id,
                                &id,
                            ),
                        }
                    } else {
                        self.complete_layer1_subagent_if_not_terminal(
                            runtime,
                            observer,
                            thread_id,
                            &id,
                        );
                    }
                }
            }
        }
    }

    fn complete_layer1_subagent_if_not_terminal(
        &mut self,
        runtime: &Arc<EngineRuntime>,
        observer: &dyn SubagentObserverPort,
        thread_id: &str,
        id: &str,
    ) {
        let Some(mut sa) = self.active_subagents.remove(id) else {
            return;
        };
        self.last_active_seq.remove(id);
        if matches!(
            runtime.layer1_subagent_status(thread_id, id),
            Some(SubagentStatus::Completed | SubagentStatus::Failed)
        ) {
            return;
        }
        sa.snapshot.status = SubagentStatus::Completed;
        sa.snapshot.completed_at_ms = Some(now_epoch_ms());
        sa.snapshot.activity = Some("done".to_string());
        runtime.record_layer1_subagent(thread_id, sa.snapshot.clone());
        runtime.append_layer1_transcript_entry(
            thread_id,
            id,
            SubagentTranscriptEntry {
                kind: SubagentTranscriptEntryKind::Status,
                title: "Completed".to_string(),
                detail: None,
                timestamp_ms: Some(now_epoch_ms()),
            },
        );
        if observer.accepts_claude_subagents() {
            observer.mark_terminal(
                thread_id,
                id,
                SubagentStatus::Completed,
                Some("done".to_string()),
            );
        }
        runtime.emit_tui(EngineStreamEvent::SubagentUpdated {
            thread_id: thread_id.to_string(),
            subagent: sa.snapshot,
        });
    }

    pub(super) fn fail_active_subagents(
        &mut self,
        runtime: &Arc<EngineRuntime>,
        observer: &dyn SubagentObserverPort,
        thread_id: &str,
        reason: &str,
        _detach_removal: bool,
    ) {
        let had_active_tools = !self.active_tool_names.is_empty();
        self.active_tool_names.clear();
        self.active_claude_tool_names.clear();
        self.child_tool_names.clear();
        if had_active_tools {
            runtime.emit_tui(EngineStreamEvent::ToolActivityUpdated {
                thread_id: thread_id.to_string(),
                tool_name: None,
            });
        }
        let err_activity = failure_reason(reason);
        let drained: Vec<(String, TrackedLayer1Subagent)> = self.active_subagents.drain().collect();
        self.last_active_seq.clear();
        for (id, mut sa) in drained {
            match sa.origin {
                SubagentOrigin::InvokeSubagent => match observer.subagent_status(thread_id, &id) {
                    Some(SubagentStatus::Running) => {
                        observer.mark_terminal(
                            thread_id,
                            &id,
                            SubagentStatus::Failed,
                            Some(err_activity.clone()),
                        );
                    }
                    None => {
                        sa.snapshot.status = SubagentStatus::Failed;
                        sa.snapshot.completed_at_ms = Some(now_epoch_ms());
                        sa.snapshot.activity = Some(err_activity.clone());
                        runtime.record_layer1_subagent(thread_id, sa.snapshot.clone());
                        runtime.emit_tui(EngineStreamEvent::SubagentUpdated {
                            thread_id: thread_id.to_string(),
                            subagent: sa.snapshot,
                        });
                    }
                    Some(SubagentStatus::Completed | SubagentStatus::Failed) => {}
                },
                SubagentOrigin::ClaudeAgent => {
                    sa.snapshot.status = SubagentStatus::Failed;
                    sa.snapshot.completed_at_ms = Some(now_epoch_ms());
                    sa.snapshot.activity = Some(err_activity.clone());
                    runtime.record_layer1_subagent(thread_id, sa.snapshot.clone());
                    runtime.append_layer1_transcript_entry(
                        thread_id,
                        &id,
                        SubagentTranscriptEntry {
                            kind: SubagentTranscriptEntryKind::Error,
                            title: "Failed".to_string(),
                            detail: Some(err_activity.clone()),
                            timestamp_ms: Some(now_epoch_ms()),
                        },
                    );
                    if observer.accepts_claude_subagents() {
                        observer.mark_terminal(
                            thread_id,
                            &id,
                            SubagentStatus::Failed,
                            Some(err_activity.clone()),
                        );
                    }
                    runtime.emit_tui(EngineStreamEvent::SubagentUpdated {
                        thread_id: thread_id.to_string(),
                        subagent: sa.snapshot,
                    });
                }
            }
        }
    }

    pub(super) fn handle_child_stream_chunk(
        &mut self,
        ctx: &ListenerToolContext<'_>,
        parent_tool_use_id: &str,
        text: &str,
    ) {
        let Some(tid) = self.resolve_target_subagent_id(ctx, parent_tool_use_id) else {
            return;
        };
        self.last_active_seq
            .insert(tid.clone(), (ctx.solicited_turn_seq, ctx.wakeup_seq));
        stream::record_child_text_chunk(
            ctx,
            &tid,
            SubagentTranscriptEntryKind::Message,
            "Message",
            text,
        );
    }

    pub(super) fn handle_child_thought_chunk(
        &mut self,
        ctx: &ListenerToolContext<'_>,
        parent_tool_use_id: &str,
        text: &str,
    ) {
        let Some(tid) = self.resolve_target_subagent_id(ctx, parent_tool_use_id) else {
            return;
        };
        self.last_active_seq
            .insert(tid.clone(), (ctx.solicited_turn_seq, ctx.wakeup_seq));
        stream::record_child_text_chunk(
            ctx,
            &tid,
            SubagentTranscriptEntryKind::Thought,
            "Thought",
            text,
        );
    }

    fn is_terminal_elsewhere(&self, ctx: &ListenerToolContext<'_>, subagent_id: &str) -> bool {
        matches!(
            ctx.runtime.layer1_subagent_status(ctx.thread_id, subagent_id),
            Some(SubagentStatus::Completed | SubagentStatus::Failed)
        ) || matches!(
            ctx.observer.subagent_status(ctx.thread_id, subagent_id),
            Some(SubagentStatus::Completed | SubagentStatus::Failed)
        )
    }

    fn resolve_target_subagent_id(
        &mut self,
        ctx: &ListenerToolContext<'_>,
        pid: &str,
    ) -> Option<String> {
        let candidate = if !pid.is_empty() && self.active_subagents.contains_key(pid) {
            pid.to_string()
        } else if !pid.is_empty() && self.is_terminal_elsewhere(ctx, pid) {
            return None;
        } else if self.active_subagents.len() == 1 {
            self.active_subagents.keys().next().cloned()?
        } else {
            return None;
        };
        if self.is_terminal_elsewhere(ctx, &candidate) {
            self.active_subagents.remove(&candidate);
            self.last_active_seq.remove(&candidate);
            return None;
        }
        Some(candidate)
    }

    fn handle_child_tool_call(
        &mut self,
        ctx: &ListenerToolContext<'_>,
        pid: &str,
        ev: ToolCallInput,
        claude_name: Option<&str>,
    ) {
        let child_name = resolve_tool_name(&ev.name, claude_name, &ev.title);
        if !ev.tool_call_id.is_empty() {
            self.child_tool_names
                .insert(ev.tool_call_id, child_name.clone());
        }
        let summary = extract_tool_call_summary_with_raw_input(
            &child_name,
            &ev.title,
            ev.raw_input.as_ref(),
            &ev.args,
        );
        if let Some(tid) = self.resolve_target_subagent_id(ctx, pid) {
            stream::record_child_tool_call_entry(
                ctx,
                &tid,
                &child_name,
                ev.raw_input.as_ref(),
                &ev.args,
                summary.as_deref(),
            );
        }
        let activity = format_child_activity(&child_name, summary.as_deref(), false);
        self.update_subagent_activity(ctx, pid, &activity, false);
    }

    fn handle_child_tool_call_update(
        &mut self,
        ctx: &ListenerToolContext<'_>,
        pid: &str,
        ev: ToolCallUpdateInput,
        is_done: bool,
        is_failed: bool,
    ) {
        let claude_name = normalize_non_empty(ev.claude_tool_name.as_deref());
        let child_name = if !ev.name.is_empty() {
            if is_done || is_failed {
                self.child_tool_names.remove(&ev.tool_call_id);
            }
            ev.name
        } else if is_done || is_failed {
            self.child_tool_names
                .remove(&ev.tool_call_id)
                .or(claude_name)
                .unwrap_or_else(|| "tool".to_string())
        } else {
            self.child_tool_names
                .get(&ev.tool_call_id)
                .cloned()
                .or(claude_name)
                .unwrap_or_else(|| "tool".to_string())
        };
        if let Some(tid) = self.resolve_target_subagent_id(ctx, pid) {
            stream::record_child_tool_update_entry(
                ctx,
                &tid,
                &child_name,
                &ev.output,
                is_done,
                is_failed,
            );
        }
        let detail = extract_tool_call_summary_with_raw_input(
            &child_name,
            ev.title.as_deref().unwrap_or(""),
            ev.raw_input.as_ref(),
            &Value::Null,
        );
        let activity = format_child_activity(&child_name, detail.as_deref(), is_failed);
        self.update_subagent_activity(ctx, pid, &activity, true);
    }

    fn update_subagent_activity(
        &mut self,
        ctx: &ListenerToolContext<'_>,
        pid: &str,
        activity: &str,
        skip_if_unchanged: bool,
    ) {
        let Some(tid) = self.resolve_target_subagent_id(ctx, pid) else {
            return;
        };
        self.last_active_seq
            .insert(tid.clone(), (ctx.solicited_turn_seq, ctx.wakeup_seq));
        let Some(sa) = self.active_subagents.get_mut(&tid) else {
            return;
        };
        if skip_if_unchanged && sa.snapshot.activity.as_deref() == Some(activity) {
            return;
        }
        sa.snapshot.activity = Some(activity.to_string());
        ctx.runtime.emit_tui(EngineStreamEvent::SubagentUpdated {
            thread_id: ctx.thread_id.to_string(),
            subagent: sa.snapshot.clone(),
        });
        if sa.origin == SubagentOrigin::InvokeSubagent {
            ctx.observer
                .update_activity_if_unlinked(ctx.thread_id, &sa.snapshot.id, activity);
            if ctx
                .observer
                .subagent_status(ctx.thread_id, &sa.snapshot.id)
                .is_none()
            {
                ctx.runtime
                    .record_layer1_subagent(ctx.thread_id, sa.snapshot.clone());
            }
        } else {
            ctx.runtime
                .record_layer1_subagent(ctx.thread_id, sa.snapshot.clone());
        }
    }

    fn finish_parent_tool_call(
        &mut self,
        ctx: &ListenerToolContext<'_>,
        ev: &ToolCallUpdateInput,
        claude_name: Option<&str>,
        is_done: bool,
        is_failed: bool,
    ) -> String {
        let resolved_name = if !ev.name.is_empty() {
            self.active_tool_names.remove(&ev.tool_call_id);
            ev.name.clone()
        } else {
            self.active_tool_names
                .remove(&ev.tool_call_id)
                .or_else(|| claude_name.map(str::to_string))
                .unwrap_or_else(|| "tool".to_string())
        };
        let resolved_output = if ev.output.is_empty() && !is_done {
            ev.status.clone()
        } else {
            ev.output.clone()
        };
        ctx.runtime.emit_tui(EngineStreamEvent::ToolResult {
            thread_id: ctx.thread_id.to_string(),
            tool_name: resolved_name.clone(),
            output: resolved_output.clone(),
            tool_call_id: (!ev.tool_call_id.is_empty()).then(|| ev.tool_call_id.clone()),
            is_error: is_failed,
            completed_at_ms: Some(now_epoch_ms()),
        });
        ctx.runtime.emit_tui(EngineStreamEvent::ToolActivityUpdated {
            thread_id: ctx.thread_id.to_string(),
            tool_name: self.active_tool_names.values().next().cloned(),
        });

        let origin_opt = self.active_subagents.get(&ev.tool_call_id).map(|sa| sa.origin);
        match origin_opt {
            Some(SubagentOrigin::ClaudeAgent) => {
                let mut should_remove = is_failed;
                if self.active_subagents.contains_key(&ev.tool_call_id)
            && !Self::is_running_anywhere(
                ctx.runtime,
                ctx.observer,
                ctx.thread_id,
                &ev.tool_call_id,
            )
        {
            self.active_subagents.remove(&ev.tool_call_id);
            self.last_active_seq.remove(&ev.tool_call_id);
        } else if let Some(sa) = self.active_subagents.get_mut(&ev.tool_call_id) {
                    if let Some(inp) = ev.raw_input.as_ref().filter(|v| !v.is_null()) {
                        if let Some(bg) = inp.get("run_in_background").and_then(Value::as_bool) {
                            sa.run_in_background = bg;
                        }
                    }
                    should_remove = is_failed || !sa.run_in_background;
                    if !should_remove {
                        sa.snapshot.activity = Some("background active".to_string());
                        ctx.runtime
                            .record_layer1_subagent(ctx.thread_id, sa.snapshot.clone());
                        if ctx.observer.accepts_claude_subagents() {
                            ctx.observer.ingest_tool_output(
                                ctx.thread_id,
                                &ev.tool_call_id,
                                &resolved_output,
                            );
                            ctx.observer.update_activity_if_unlinked(
                                ctx.thread_id,
                                &ev.tool_call_id,
                                "background active",
                            );
                        }
                        stream::record_parent_subagent_finish(
                            ctx,
                            &ev.tool_call_id,
                            false,
                            &resolved_output,
                            true,
                        );
                        ctx.runtime.emit_tui(EngineStreamEvent::SubagentUpdated {
                            thread_id: ctx.thread_id.to_string(),
                            subagent: sa.snapshot.clone(),
                        });
                    }
                }
                if should_remove {
                    if let Some(mut finished) = self.active_subagents.remove(&ev.tool_call_id) {
                        self.last_active_seq.remove(&ev.tool_call_id);
                        if let Some(inp) = ev.raw_input.as_ref().filter(|v| !v.is_null()) {
                            finished.snapshot.role =
                                extract_subagent_role(inp, ev.title.as_deref().unwrap_or(""));
                            finished.snapshot.agent_type = extract_subagent_type(inp);
                        }
                        let (term_status, term_act) = if is_failed {
                            (SubagentStatus::Failed, failure_reason(&resolved_output))
                        } else {
                            (SubagentStatus::Completed, "done".to_string())
                        };
                        finished.snapshot.status = term_status;
                        finished.snapshot.completed_at_ms = Some(now_epoch_ms());
                        finished.snapshot.activity = Some(term_act.clone());
                        ctx.runtime
                            .record_layer1_subagent(ctx.thread_id, finished.snapshot.clone());
                        stream::record_parent_subagent_finish(
                            ctx,
                            &ev.tool_call_id,
                            is_failed,
                            &resolved_output,
                            false,
                        );
                        if ctx.observer.accepts_claude_subagents() {
                            ctx.observer.ingest_tool_output(
                                ctx.thread_id,
                                &ev.tool_call_id,
                                &resolved_output,
                            );
                            ctx.observer.mark_terminal(
                                ctx.thread_id,
                                &ev.tool_call_id,
                                term_status,
                                Some(term_act),
                            );
                        }
                        ctx.runtime.emit_tui(EngineStreamEvent::SubagentUpdated {
                            thread_id: ctx.thread_id.to_string(),
                            subagent: finished.snapshot,
                        });
                    }
                }
            }
            Some(SubagentOrigin::InvokeSubagent) => {
                if is_failed {
                    let act = failure_reason(&resolved_output);
                    ctx.observer.mark_terminal(
                        ctx.thread_id,
                        &ev.tool_call_id,
                        SubagentStatus::Failed,
                        Some(act.clone()),
                    );
                    if let Some(mut sa) = self.active_subagents.remove(&ev.tool_call_id) {
                        if ctx
                            .observer
                            .subagent_status(ctx.thread_id, &ev.tool_call_id)
                            .is_none()
                        {
                            sa.snapshot.status = SubagentStatus::Failed;
                            sa.snapshot.completed_at_ms = Some(now_epoch_ms());
                            sa.snapshot.activity = Some(act);
                            ctx.runtime
                                .record_layer1_subagent(ctx.thread_id, sa.snapshot.clone());
                            ctx.runtime.emit_tui(EngineStreamEvent::SubagentUpdated {
                                thread_id: ctx.thread_id.to_string(),
                                subagent: sa.snapshot,
                            });
                        }
                    }
                    self.last_active_seq.remove(&ev.tool_call_id);
                } else if let Some(sa) = self.active_subagents.get_mut(&ev.tool_call_id) {
                    self.last_active_seq.insert(
                        ev.tool_call_id.clone(),
                        (ctx.solicited_turn_seq, ctx.wakeup_seq),
                    );
                    ctx.observer
                        .ingest_tool_output(ctx.thread_id, &ev.tool_call_id, &ev.output);
                    sa.snapshot.activity = Some("background active".to_string());
                    ctx.observer.update_activity_if_unlinked(
                        ctx.thread_id,
                        &ev.tool_call_id,
                        "background active",
                    );
                    if ctx
                        .observer
                        .subagent_status(ctx.thread_id, &ev.tool_call_id)
                        .is_none()
                    {
                        ctx.runtime
                            .record_layer1_subagent(ctx.thread_id, sa.snapshot.clone());
                    }
                }
            }
            None => {}
        }

        resolved_name
    }

    fn progress_parent_tool_call(
        &mut self,
        ctx: &ListenerToolContext<'_>,
        ev: &ToolCallUpdateInput,
        claude_name: Option<&str>,
    ) -> String {
        let resolved_name = if !ev.name.is_empty() {
            if !ev.tool_call_id.is_empty() {
                self.active_tool_names
                    .insert(ev.tool_call_id.clone(), ev.name.clone());
            }
            ev.name.clone()
        } else if let Some(existing) = self.active_tool_names.get(&ev.tool_call_id) {
            existing.clone()
        } else {
            let fallback = claude_name
                .map(str::to_string)
                .or_else(|| normalize_non_empty(ev.title.as_deref()))
                .unwrap_or_else(|| "tool".to_string());
            if !ev.tool_call_id.is_empty() {
                self.active_tool_names
                    .insert(ev.tool_call_id.clone(), fallback.clone());
            }
            fallback
        };

        if self.active_subagents.contains_key(&ev.tool_call_id)
            && !Self::is_running_anywhere(
                ctx.runtime,
                ctx.observer,
                ctx.thread_id,
                &ev.tool_call_id,
            )
        {
            self.active_subagents.remove(&ev.tool_call_id);
            self.last_active_seq.remove(&ev.tool_call_id);
        } else if let Some(sa) = self.active_subagents.get_mut(&ev.tool_call_id) {
            self.last_active_seq.insert(
                ev.tool_call_id.clone(),
                (ctx.solicited_turn_seq, ctx.wakeup_seq),
            );
            stream::record_parent_tool_progress(ctx, &ev.tool_call_id, &ev.status, &ev.output);
            if sa.origin == SubagentOrigin::ClaudeAgent {
                if let Some(inp) = ev.raw_input.as_ref().filter(|v| !v.is_null()) {
                    if let Some(bg) = inp.get("run_in_background").and_then(Value::as_bool) {
                        sa.run_in_background = bg;
                    }
                    let next_role =
                        extract_subagent_role(inp, ev.title.as_deref().unwrap_or(""));
                    let next_type = extract_subagent_type(inp);
                    if sa.snapshot.role != next_role || sa.snapshot.agent_type != next_type {
                        sa.snapshot.role = next_role;
                        sa.snapshot.agent_type = next_type;
                        ctx.runtime
                            .record_layer1_subagent(ctx.thread_id, sa.snapshot.clone());
                        ctx.runtime.emit_tui(EngineStreamEvent::SubagentUpdated {
                            thread_id: ctx.thread_id.to_string(),
                            subagent: sa.snapshot.clone(),
                        });
                    }
                }
            }
        }

        ctx.runtime.emit_tui(EngineStreamEvent::ToolProgress {
            thread_id: ctx.thread_id.to_string(),
            tool_call_id: (!ev.tool_call_id.is_empty()).then(|| ev.tool_call_id.clone()),
            tool_name: resolved_name.clone(),
            status: (!ev.status.is_empty()).then_some(ev.status.clone()),
            summary: ev.title.as_deref().filter(|t| !t.trim().is_empty()).map(str::to_string),
            output: (!ev.output.is_empty()).then_some(ev.output.clone()),
            updated_at_ms: Some(now_epoch_ms()),
        });
        resolved_name
    }
}

pub(super) fn sync_session_plan_entries(
    runtime: &EngineRuntime,
    thread_id: &str,
    session_id: &str,
    entries: Vec<PlanEntry>,
) {
    let should_emit = if let Ok(mut state) = runtime.lock() {
        match state.active_acp_sessions.get_mut(thread_id) {
            Some(entry) if entry.session_id == session_id => {
                entry.plan_entries = entries.clone();
                true
            }
            Some(_) => false,
            None => true,
        }
    } else {
        false
    };
    if should_emit {
        runtime.emit_tui(EngineStreamEvent::PlanUpdated {
            thread_id: thread_id.to_string(),
            entries,
        });
    }
}

fn normalize_non_empty(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn resolve_tool_name(name: &str, claude_tool_name: Option<&str>, title: &str) -> String {
    if !name.is_empty() {
        name.to_string()
    } else if let Some(cn) = normalize_non_empty(claude_tool_name) {
        cn
    } else if !title.is_empty() {
        title.to_string()
    } else {
        "tool".to_string()
    }
}

fn format_child_activity(child_name: &str, summary: Option<&str>, is_failed: bool) -> String {
    let raw = match summary {
        Some(s) if s != child_name => format!("{child_name}: {s}"),
        _ if is_failed => format!("{child_name}: failed"),
        _ => child_name.to_string(),
    };
    truncate_chars_with_ellipsis(&raw, 80)
}

fn is_failed_or_cancelled_tool_status(status: &str) -> bool {
    matches!(
        status.trim().to_ascii_lowercase().as_str(),
        "failed" | "error" | "cancelled" | "canceled" | "aborted"
    )
}

fn failure_reason(output: &str) -> String {
    if output.trim().is_empty() {
        "failed".to_string()
    } else {
        output.trim().chars().take(60).collect()
    }
}
