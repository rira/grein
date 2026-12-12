use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use grein_core::port::dto::{
    EngineStreamEvent, PlanEntry, SubagentSnapshot, SubagentStatus,
};
use serde_json::Value;
use tokio::sync::Notify;

use crate::subagent_watch::SubagentObserverPort;

use super::super::types::{
    extract_subagent_role, extract_subagent_type, extract_tool_call_summary_with_raw_input,
    now_epoch_ms, truncate_chars_with_ellipsis,
};
use super::task_tracker::ClaudeTaskTracker;
use super::{EngineRuntime, SubagentOrigin, TrackedLayer1Subagent};

pub(super) struct ListenerShutdownGuard(Arc<Notify>);

impl Drop for ListenerShutdownGuard {
    fn drop(&mut self) {
        self.0.notify_waiters();
    }
}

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
    next_subagent_gen: u64,
    subagent_gens: Arc<Mutex<HashMap<String, u64>>>,
    subagent_shutdown: Arc<Notify>,
    task_tracker: ClaudeTaskTracker,
}

impl ListenerToolTracker {
    pub(super) fn new() -> (Self, ListenerShutdownGuard) {
        let subagent_shutdown = Arc::new(Notify::new());
        let guard = ListenerShutdownGuard(Arc::clone(&subagent_shutdown));
        let tracker = Self {
            active_tool_names: HashMap::new(),
            active_claude_tool_names: HashMap::new(),
            child_tool_names: HashMap::new(),
            active_subagents: HashMap::new(),
            last_active_seq: HashMap::new(),
            next_subagent_gen: 0,
            subagent_gens: Arc::new(Mutex::new(HashMap::new())),
            subagent_shutdown,
            task_tracker: ClaudeTaskTracker::default(),
        };
        (tracker, guard)
    }

    pub(super) fn on_start_solicited(&mut self) {
        self.task_tracker.clear_if_no_active();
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
            self.next_subagent_gen += 1;
            {
                let mut gens = self
                    .subagent_gens
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                gens.insert(ev.tool_call_id.clone(), self.next_subagent_gen);
            }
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
            };
            self.last_active_seq.insert(
                ev.tool_call_id.clone(),
                (ctx.solicited_turn_seq, ctx.wakeup_seq),
            );
            self.active_subagents.insert(
                ev.tool_call_id,
                TrackedLayer1Subagent {
                    snapshot: snap.clone(),
                    origin,
                    run_in_background,
                    generation: self.next_subagent_gen,
                    launched_turn_seq: ctx.solicited_turn_seq,
                    launched_unsolicited: !ctx.solicited_in_flight,
                    launched_wakeup_seq: ctx.wakeup_seq,
                },
            );
            ctx.runtime.emit_tui(EngineStreamEvent::SubagentUpdated {
                thread_id: ctx.thread_id.to_string(),
                subagent: snap.clone(),
            });
            if is_invoke_subagent {
                ctx.observer.register_subagent(ctx.thread_id, snap);
            }
        }
    }

    pub(super) fn handle_tool_call_update(
        &mut self,
        ctx: &ListenerToolContext<'_>,
        ev: ToolCallUpdateInput,
    ) {
        let is_done =
            ev.status.eq_ignore_ascii_case("completed") || ev.status.eq_ignore_ascii_case("done");
        let is_failed =
            ev.status.eq_ignore_ascii_case("failed") || ev.status.eq_ignore_ascii_case("error");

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
            self.active_subagents
                .get(id)
                .is_some_and(|sa| sa.origin == SubagentOrigin::InvokeSubagent)
        }) {
            observer.poll_now();
        }

        for id in eligible_ids {
            let Some(origin) = self.active_subagents.get(&id).map(|sa| sa.origin) else {
                continue;
            };
            match origin {
                SubagentOrigin::InvokeSubagent => match observer.subagent_status(thread_id, &id) {
                    Some(SubagentStatus::Completed | SubagentStatus::Failed) | None => {
                        self.active_subagents.remove(&id);
                        self.last_active_seq.remove(&id);
                    }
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
                    if let Some(mut sa) = self.active_subagents.remove(&id) {
                        self.last_active_seq.remove(&id);
                        sa.snapshot.status = SubagentStatus::Completed;
                        sa.snapshot.activity = Some("done".to_string());
                        runtime.emit_tui(EngineStreamEvent::SubagentUpdated {
                            thread_id: thread_id.to_string(),
                            subagent: sa.snapshot,
                        });
                        schedule_claude_subagent_removal(
                            Arc::downgrade(runtime),
                            &self.subagent_gens,
                            Some(&self.subagent_shutdown),
                            thread_id.to_string(),
                            id,
                            sa.generation,
                            runtime.subagent_removal_delay(),
                        );
                    }
                }
            }
        }
    }

    pub(super) fn fail_active_subagents(
        &mut self,
        runtime: &Arc<EngineRuntime>,
        observer: &dyn SubagentObserverPort,
        thread_id: &str,
        reason: &str,
        detach_removal: bool,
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
                SubagentOrigin::InvokeSubagent => {
                    if matches!(
                        observer.subagent_status(thread_id, &id),
                        None | Some(SubagentStatus::Running)
                    ) {
                        observer.mark_terminal(
                            thread_id,
                            &id,
                            SubagentStatus::Failed,
                            Some(err_activity.clone()),
                        );
                    }
                }
                SubagentOrigin::ClaudeAgent => {
                    sa.snapshot.status = SubagentStatus::Failed;
                    sa.snapshot.activity = Some(err_activity.clone());
                    runtime.emit_tui(EngineStreamEvent::SubagentUpdated {
                        thread_id: thread_id.to_string(),
                        subagent: sa.snapshot,
                    });
                    schedule_claude_subagent_removal(
                        Arc::downgrade(runtime),
                        &self.subagent_gens,
                        (!detach_removal).then_some(&self.subagent_shutdown),
                        thread_id.to_string(),
                        id,
                        sa.generation,
                        runtime.subagent_removal_delay(),
                    );
                }
            }
        }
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
        let target_id = if self.active_subagents.contains_key(pid) {
            Some(pid.to_string())
        } else if self.active_subagents.len() == 1 {
            self.active_subagents.keys().next().cloned()
        } else {
            None
        };
        let Some(tid) = target_id else {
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
                if let Some(sa) = self.active_subagents.get_mut(&ev.tool_call_id) {
                    if let Some(inp) = ev.raw_input.as_ref().filter(|v| !v.is_null()) {
                        if let Some(bg) = inp.get("run_in_background").and_then(Value::as_bool) {
                            sa.run_in_background = bg;
                        }
                    }
                    should_remove = is_failed || !sa.run_in_background;
                    if !should_remove {
                        sa.snapshot.activity = Some("background active".to_string());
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
                        finished.snapshot.activity = Some(term_act);
                        ctx.runtime.emit_tui(EngineStreamEvent::SubagentUpdated {
                            thread_id: ctx.thread_id.to_string(),
                            subagent: finished.snapshot,
                        });
                        schedule_claude_subagent_removal(
                            Arc::downgrade(ctx.runtime),
                            &self.subagent_gens,
                            Some(&self.subagent_shutdown),
                            ctx.thread_id.to_string(),
                            ev.tool_call_id.clone(),
                            finished.generation,
                            ctx.runtime.subagent_removal_delay(),
                        );
                    }
                }
            }
            Some(SubagentOrigin::InvokeSubagent) => {
                if is_failed {
                    ctx.observer.mark_terminal(
                        ctx.thread_id,
                        &ev.tool_call_id,
                        SubagentStatus::Failed,
                        Some(failure_reason(&resolved_output)),
                    );
                    self.active_subagents.remove(&ev.tool_call_id);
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

        if let Some(sa) = self.active_subagents.get_mut(&ev.tool_call_id) {
            self.last_active_seq.insert(
                ev.tool_call_id.clone(),
                (ctx.solicited_turn_seq, ctx.wakeup_seq),
            );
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

fn failure_reason(output: &str) -> String {
    if output.trim().is_empty() {
        "failed".to_string()
    } else {
        output.trim().chars().take(60).collect()
    }
}

fn schedule_claude_subagent_removal(
    runtime: std::sync::Weak<EngineRuntime>,
    subagent_gens: &Arc<Mutex<HashMap<String, u64>>>,
    shutdown_notify: Option<&Arc<Notify>>,
    thread_id: String,
    subagent_id: String,
    expected_gen: u64,
    delay: std::time::Duration,
) {
    if tokio::runtime::Handle::try_current().is_err() {
        return;
    }
    let gens = Arc::clone(subagent_gens);
    let notify = shutdown_notify.map(Arc::clone);
    tokio::spawn(async move {
        if let Some(n) = notify {
            tokio::select! {
                _ = tokio::time::sleep(delay) => {}
                _ = n.notified() => return,
            }
        } else {
            tokio::time::sleep(delay).await;
        }
        let Some(rt) = runtime.upgrade() else {
            return;
        };
        let should_emit = {
            let mut guard = gens.lock().unwrap_or_else(|p| p.into_inner());
            if guard.get(&subagent_id) == Some(&expected_gen) {
                guard.remove(&subagent_id);
                true
            } else {
                false
            }
        };
        if should_emit {
            rt.emit_tui(EngineStreamEvent::SubagentRemoved {
                thread_id,
                subagent_id,
            });
        }
    });
}
