use std::collections::{HashMap, HashSet};

use grein_core::model::{NodeId, ThreadStatus};
use grein_core::port::dto::{EngineStreamEvent, SubagentStatus};
use tokio::sync::oneshot;

use crate::subagent_watch::SubagentObserverPort;

use super::super::types::EngineError;
use super::listener::ListenerContext;
use super::EngineRuntime;

pub(super) enum TurnPhase {
    Idle {
        last_solicited_error_emitted: bool,
        last_solicited_completed_emitted: bool,
    },
    Solicited {
        done_tx: Option<oneshot::Sender<Result<NodeId, EngineError>>>,
        accumulated_text: String,
        streaming_emitted: bool,
    },
    Unsolicited {
        accumulated_text: String,
        streaming_emitted: bool,
        quiet_deadline: Option<tokio::time::Instant>,
        wakeup_active: bool,
    },
}

impl TurnPhase {
    pub(super) fn idle() -> Self {
        Self::Idle {
            last_solicited_error_emitted: false,
            last_solicited_completed_emitted: false,
        }
    }

    pub(super) fn idle_after_solicited_completed() -> Self {
        Self::Idle {
            last_solicited_error_emitted: false,
            last_solicited_completed_emitted: true,
        }
    }

    pub(super) fn is_solicited(&self) -> bool {
        matches!(self, Self::Solicited { .. })
    }

    pub(super) fn quiet_deadline(&self) -> Option<tokio::time::Instant> {
        match self {
            Self::Unsolicited { quiet_deadline, .. } => *quiet_deadline,
            _ => None,
        }
    }
}

#[derive(Default)]
pub(super) struct UnsolicitedActivityTracker {
    active_parent_tools: HashSet<String>,
    active_child_tools: HashMap<String, HashSet<String>>,
    current_wakeup_subagents: HashSet<String>,
}

fn is_terminal_tool_status(status: &str) -> bool {
    matches!(
        status.trim().to_ascii_lowercase().as_str(),
        "completed" | "done" | "failed" | "error" | "cancelled" | "canceled" | "aborted"
    )
}

fn is_failed_tool_status(status: &str) -> bool {
    matches!(
        status.trim().to_ascii_lowercase().as_str(),
        "failed" | "error" | "cancelled" | "canceled" | "aborted"
    )
}

fn is_subagent_tool(name: &str, claude_tool_name: Option<&str>) -> bool {
    let is_invoke = name == "invoke_subagent" || name.contains("invoke_subagent");
    let is_claude = matches!(claude_tool_name.unwrap_or(name), "Agent" | "Task");
    is_invoke || is_claude
}

impl UnsolicitedActivityTracker {
    pub(super) fn reset(&mut self) {
        self.active_parent_tools.clear();
        self.active_child_tools.clear();
        self.current_wakeup_subagents.clear();
    }

    pub(super) fn on_tool_call(
        &mut self,
        tool_call_id: &str,
        name: &str,
        claude_tool_name: Option<&str>,
        parent_tool_use_id: Option<&str>,
        is_solicited: bool,
    ) {
        if let Some(parent_id) = parent_tool_use_id.map(str::trim).filter(|p| !p.is_empty()) {
            if !tool_call_id.trim().is_empty() {
                self.active_child_tools
                    .entry(parent_id.to_string())
                    .or_default()
                    .insert(tool_call_id.to_string());
            }
            return;
        }
        if !tool_call_id.trim().is_empty() {
            self.active_parent_tools.insert(tool_call_id.to_string());
            if !is_solicited && is_subagent_tool(name, claude_tool_name) {
                self.current_wakeup_subagents
                    .insert(tool_call_id.to_string());
            }
        }
    }

    pub(super) fn on_tool_call_update(
        &mut self,
        tool_call_id: &str,
        status: &str,
        parent_tool_use_id: Option<&str>,
    ) {
        let terminal = is_terminal_tool_status(status);
        if let Some(parent_id) = parent_tool_use_id.map(str::trim).filter(|p| !p.is_empty()) {
            if terminal && !tool_call_id.trim().is_empty() {
                if let Some(children) = self.active_child_tools.get_mut(parent_id) {
                    children.remove(tool_call_id);
                    if children.is_empty() {
                        self.active_child_tools.remove(parent_id);
                    }
                }
            }
            return;
        }
        if terminal && !tool_call_id.trim().is_empty() {
            self.active_parent_tools.remove(tool_call_id);
            self.active_child_tools.remove(tool_call_id);
            if is_failed_tool_status(status) {
                self.current_wakeup_subagents.remove(tool_call_id);
            }
        }
    }

    pub(super) fn has_active_work(
        &self,
        observer: &dyn SubagentObserverPort,
        thread_id: &str,
        awaiting_permission: bool,
    ) -> bool {
        awaiting_permission
            || !self.active_parent_tools.is_empty()
            || self.active_child_tools.values().any(|c| !c.is_empty())
            || self.current_wakeup_subagents.iter().any(|id| {
                observer.subagent_status(thread_id, id) == Some(SubagentStatus::Running)
                    && observer.is_confirmed_running(thread_id, id)
            })
    }
}

impl ListenerContext {
    pub(super) fn enter_unsolicited_if_idle(&mut self) {
        if matches!(self.phase, TurnPhase::Idle { .. }) {
            self.phase = TurnPhase::Unsolicited {
                accumulated_text: String::new(),
                streaming_emitted: false,
                quiet_deadline: None,
                wakeup_active: false,
            };
        }
    }

    pub(super) fn arm_unsolicited_quiet(&mut self) {
        if self.awaiting_permission {
            return;
        }
        let timeout = self.runtime.quiet_timeout();
        if let TurnPhase::Unsolicited { quiet_deadline, .. } = &mut self.phase {
            *quiet_deadline = Some(tokio::time::Instant::now() + timeout);
        }
    }

    pub(super) fn record_unsolicited_wakeup(&mut self) {
        self.enter_unsolicited_if_idle();
        if let TurnPhase::Unsolicited { wakeup_active, .. } = &mut self.phase {
            if !*wakeup_active {
                *wakeup_active = true;
                self.wakeup_seq += 1;
            }
        }
    }

    pub(super) fn unsolicited_has_active_work(&self) -> bool {
        self.unsolicited_tracker.has_active_work(
            self.subagent_observer.as_ref(),
            &self.thread_id,
            self.awaiting_permission,
        )
    }

    pub(super) fn finalize_unsolicited_text(&mut self, accumulated_text: String) {
        self.unsolicited_tracker.reset();
        if !accumulated_text.trim().is_empty() {
            let parent_leaf = self.reload_active_leaf_or_current();
            if let Ok(new_leaf) =
                self.runtime
                    .persist_assistant_node(self.tid, parent_leaf, accumulated_text)
            {
                self.current_leaf_id = new_leaf;
            }
        }
        let _ = self
            .runtime
            .storage
            .update_thread_status(&self.tid, ThreadStatus::Idle);
        self.runtime.emit_tui(EngineStreamEvent::TurnCompleted {
            thread_id: self.thread_id.clone(),
            billed_tokens: None,
        });
        self.runtime
            .emit_tui(EngineStreamEvent::ThreadStatusChanged {
                thread_id: self.thread_id.clone(),
                status: "idle".to_string(),
            });
        self.tool_tracker.finalize_eligible_subagents(
            &self.runtime,
            self.subagent_observer.as_ref(),
            &self.thread_id,
            self.solicited_turn_seq,
            self.wakeup_seq,
            true,
        );
        self.runtime.reconcile_parent_idle(&self.thread_id, false);
    }

    pub(super) fn finalize_unsolicited(&mut self) {
        let prev = std::mem::replace(&mut self.phase, TurnPhase::idle());
        if let TurnPhase::Unsolicited {
            accumulated_text, ..
        } = prev
        {
            self.finalize_unsolicited_text(accumulated_text);
        }
    }

    pub(super) fn handle_quiet_timeout(&mut self) {
        if let TurnPhase::Unsolicited {
            accumulated_text,
            streaming_emitted,
            wakeup_active,
            ..
        } = &self.phase
        {
            if self.unsolicited_has_active_work() {
                self.arm_unsolicited_quiet();
                return;
            }
            if !accumulated_text.trim().is_empty() || *streaming_emitted || *wakeup_active {
                self.finalize_unsolicited();
            } else {
                self.unsolicited_tracker.reset();
                self.phase = TurnPhase::idle();
            }
        }
    }
}

pub(super) fn emit_idle_reconcile_status(runtime: &EngineRuntime, thread_id: &str) {
    let Some(tid) = super::super::types::parse_typed_id::<grein_core::model::ThreadId>(thread_id)
    else {
        return;
    };
    let Ok(Some(thread)) = runtime.storage.get_thread(&tid) else {
        return;
    };
    let status = if thread.status == ThreadStatus::Error {
        "error"
    } else {
        if thread.status != ThreadStatus::Idle {
            let _ = runtime
                .storage
                .update_thread_status(&tid, ThreadStatus::Idle);
        }
        "idle"
    };
    runtime.emit_tui(EngineStreamEvent::ThreadStatusChanged {
        thread_id: tid.0.to_string(),
        status: status.to_string(),
    });
}

impl ListenerContext {
    pub(super) fn emit_idle_reconcile_status(&self) {
        emit_idle_reconcile_status(&self.runtime, &self.thread_id);
    }

    pub(super) fn cancel_unsolicited_if_active(&mut self, ack_tx: oneshot::Sender<()>) {
        if matches!(self.phase, TurnPhase::Solicited { .. }) {
            let _ = ack_tx.send(());
            return;
        }
        let (_, cancel_task) = self.cancel_pending_permissions();
        if !matches!(self.phase, TurnPhase::Unsolicited { .. }) {
            self.emit_idle_reconcile_status();
            self.runtime.reconcile_parent_idle(&self.thread_id, true);
            if let Some(task) = cancel_task {
                tokio::spawn(async move {
                    let _ = task.await;
                    let _ = ack_tx.send(());
                });
            } else {
                let _ = ack_tx.send(());
            }
            return;
        }
        self.user_chunk_buf.clear();
        self.unsolicited_tracker.reset();
        let prev = std::mem::replace(&mut self.phase, TurnPhase::idle());
        self.tool_tracker.fail_active_subagents(
            &self.runtime,
            self.subagent_observer.as_ref(),
            &self.thread_id,
            "cancelled",
            false,
        );
        let mut emitted_cancelled = false;
        if let TurnPhase::Unsolicited {
            accumulated_text,
            streaming_emitted,
            wakeup_active,
            ..
        } = prev
        {
            if !accumulated_text.trim().is_empty() || streaming_emitted || wakeup_active {
                let _ = self
                    .runtime
                    .storage
                    .update_thread_status(&self.tid, ThreadStatus::Idle);
                self.runtime.emit_tui(EngineStreamEvent::TurnCancelled {
                    thread_id: self.thread_id.clone(),
                    stop_reason: Some("cancelled".to_string()),
                    billed_tokens: None,
                });
                self.runtime
                    .emit_tui(EngineStreamEvent::ThreadStatusChanged {
                        thread_id: self.thread_id.clone(),
                        status: "idle".to_string(),
                    });
                emitted_cancelled = true;
            }
        }
        if !emitted_cancelled {
            self.emit_idle_reconcile_status();
        }
        self.runtime.reconcile_parent_idle(&self.thread_id, true);
        if let Some(task) = cancel_task {
            tokio::spawn(async move {
                let _ = task.await;
                let _ = ack_tx.send(());
            });
        } else {
            let _ = ack_tx.send(());
        }
    }
}
