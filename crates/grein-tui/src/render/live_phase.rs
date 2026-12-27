use ratatui::style::Color;

use crate::app::{App, UnreadBadge, UrgentModal};
use crate::engine_port::{PlanEntryStatus, SubagentStatus};
use crate::status::now_epoch_ms;
use crate::theme::ThemePalette;
use crate::transcript::TranscriptBlock;

use super::chrome::{tail_single_line, truncate_single_line};

pub const DEFAULT_TURN_STALL_THRESHOLD_MS: u64 = 10 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveThreadPhase {
    Cancelling,
    PermissionRequired {
        tool_name: Option<String>,
    },
    Stalled {
        silent_s: u64,
    },
    RunningTools {
        primary_name: String,
        summary: Option<String>,
        extra_count: usize,
        live_status: Option<String>,
        elapsed_s: u64,
    },
    Thinking {
        snippet: Option<String>,
        elapsed_s: u64,
    },
    RunningSubagents {
        count: usize,
        primary_activity: Option<String>,
        elapsed_s: u64,
    },
    Responding {
        elapsed_s: u64,
    },
    Connecting {
        elapsed_s: u64,
    },
    WaitingForModel {
        elapsed_s: u64,
    },
    Error,
    Idle,
}

impl From<&grein_core::LiveThreadPhase> for LiveThreadPhase {
    fn from(phase: &grein_core::LiveThreadPhase) -> Self {
        match phase {
            grein_core::LiveThreadPhase::Cancelling => Self::Cancelling,
            grein_core::LiveThreadPhase::PermissionRequired { tool_name } => {
                Self::PermissionRequired {
                    tool_name: tool_name.clone(),
                }
            }
            grein_core::LiveThreadPhase::Stalled { silent_s } => Self::Stalled {
                silent_s: *silent_s,
            },
            grein_core::LiveThreadPhase::RunningTools {
                primary_name,
                summary,
                extra_count,
                live_status,
                elapsed_s,
            } => Self::RunningTools {
                primary_name: primary_name.clone(),
                summary: summary.clone(),
                extra_count: *extra_count,
                live_status: live_status.clone(),
                elapsed_s: *elapsed_s,
            },
            grein_core::LiveThreadPhase::Thinking { snippet, elapsed_s } => Self::Thinking {
                snippet: snippet.clone(),
                elapsed_s: *elapsed_s,
            },
            grein_core::LiveThreadPhase::RunningSubagents {
                count,
                primary_activity,
                elapsed_s,
            } => Self::RunningSubagents {
                count: *count,
                primary_activity: primary_activity.clone(),
                elapsed_s: *elapsed_s,
            },
            grein_core::LiveThreadPhase::Responding { elapsed_s } => Self::Responding {
                elapsed_s: *elapsed_s,
            },
            grein_core::LiveThreadPhase::Connecting { elapsed_s } => Self::Connecting {
                elapsed_s: *elapsed_s,
            },
            grein_core::LiveThreadPhase::WaitingForModel { elapsed_s } => Self::WaitingForModel {
                elapsed_s: *elapsed_s,
            },
            grein_core::LiveThreadPhase::Error => Self::Error,
            grein_core::LiveThreadPhase::Idle => Self::Idle,
        }
    }
}

impl LiveThreadPhase {
    pub fn is_busy(&self) -> bool {
        !matches!(self, Self::Error | Self::Idle)
    }

    pub fn telemetry_label(&self) -> String {
        match self {
            Self::Cancelling => "cancelling".to_string(),
            Self::PermissionRequired { tool_name } => match tool_name {
                Some(tool) => format!("⚠ approve: {}", truncate_single_line(tool, 20)),
                None => "⚠ permission".to_string(),
            },
            Self::Stalled { silent_s } => {
                format!("⚠ stalled · silent {}", format_silent_duration(*silent_s))
            }
            Self::RunningTools {
                primary_name,
                summary,
                extra_count,
                live_status,
                elapsed_s,
            } => {
                let name = truncate_single_line(primary_name, 18);
                let detail = summary
                    .as_deref()
                    .or(live_status.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && *s != primary_name.as_str())
                    .map(|d| format!(" ({})", truncate_single_line(d, 22)))
                    .unwrap_or_default();
                let extra = if *extra_count > 0 {
                    format!(" (+{extra_count})")
                } else {
                    String::new()
                };
                format!(
                    "tool: {name}{detail}{extra} · {}",
                    format_elapsed_secs(*elapsed_s)
                )
            }
            Self::Thinking { snippet, elapsed_s } => match snippet {
                Some(s) => format!("thinking: {s} · {}", format_elapsed_secs(*elapsed_s)),
                None => format!("thinking · {}", format_elapsed_secs(*elapsed_s)),
            },
            Self::RunningSubagents {
                count,
                primary_activity,
                elapsed_s,
            } => {
                let noun = if *count == 1 { "subagent" } else { "subagents" };
                match primary_activity {
                    Some(act) => format!(
                        "{count} {noun} · {} · {}",
                        truncate_single_line(act, 20),
                        format_elapsed_secs(*elapsed_s)
                    ),
                    None => format!("{count} {noun} · {}", format_elapsed_secs(*elapsed_s)),
                }
            }
            Self::Responding { elapsed_s } => {
                format!("responding · {}", format_elapsed_secs(*elapsed_s))
            }
            Self::Connecting { elapsed_s } => {
                format!("connecting · {}", format_elapsed_secs(*elapsed_s))
            }
            Self::WaitingForModel { elapsed_s } => {
                format!("waiting · {}", format_elapsed_secs(*elapsed_s))
            }
            Self::Error => "✗ error".to_string(),
            Self::Idle => "✓ idle".to_string(),
        }
    }

    pub fn compact_label(&self) -> String {
        match self {
            Self::Cancelling => "cancel".to_string(),
            Self::PermissionRequired { .. } => "⚠ permission".to_string(),
            Self::Stalled { silent_s } => {
                format!("⚠ stalled {}", format_silent_duration(*silent_s))
            }
            Self::RunningTools { extra_count, .. } => {
                if *extra_count > 0 {
                    format!("tool (+{extra_count})")
                } else {
                    "tool".to_string()
                }
            }
            Self::Thinking { .. } => "thinking".to_string(),
            Self::RunningSubagents { count, .. } => format!("{count} sub"),
            Self::Responding { .. } => "responding".to_string(),
            Self::Connecting { .. } => "connecting".to_string(),
            Self::WaitingForModel { .. } => "waiting".to_string(),
            Self::Error => "✗ error".to_string(),
            Self::Idle => "✓ idle".to_string(),
        }
    }

    pub fn glyph_and_color(
        &self,
        theme: &ThemePalette,
        show_idle_root: bool,
    ) -> Option<(&'static str, Color)> {
        match self {
            Self::Cancelling => Some(("⊘", theme.warning)),
            Self::PermissionRequired { .. } | Self::Stalled { .. } => Some(("⚠", theme.warning)),
            Self::RunningTools { .. } => Some(("⚙", theme.accent)),
            Self::Thinking { .. }
            | Self::RunningSubagents { .. }
            | Self::Responding { .. }
            | Self::Connecting { .. }
            | Self::WaitingForModel { .. } => Some(("●", theme.accent)),
            Self::Error => Some(("✗", theme.error)),
            Self::Idle => show_idle_root.then_some(("ᛉ", theme.success)),
        }
    }

    pub fn telemetry_text_and_style(
        &self,
        spin: &str,
        theme: &ThemePalette,
    ) -> (String, Color, Option<String>) {
        match self {
            Self::Cancelling => (
                format!("{spin} cancelling"),
                theme.warning,
                Some(format!("{spin} cancel")),
            ),
            Self::PermissionRequired { .. } => (
                self.telemetry_label(),
                theme.warning,
                Some("⚠ permission".to_string()),
            ),
            Self::Stalled { .. } => (
                self.telemetry_label(),
                theme.warning,
                Some(self.compact_label()),
            ),
            Self::RunningTools { .. }
            | Self::Thinking { .. }
            | Self::RunningSubagents { .. }
            | Self::Responding { .. }
            | Self::Connecting { .. }
            | Self::WaitingForModel { .. } => (
                format!("{spin} {}", self.telemetry_label()),
                theme.accent,
                Some(format!("{spin} {}", self.compact_label())),
            ),
            Self::Error => ("✗ error".to_string(), theme.error, None),
            Self::Idle => ("✓ idle".to_string(), theme.success, None),
        }
    }

    pub fn header_badge(&self, spin: &str, theme: &ThemePalette) -> Option<(String, Color, bool)> {
        match self {
            Self::Cancelling => Some(("⊘ cancelling".to_string(), theme.warning, false)),
            Self::PermissionRequired { tool_name } => {
                let text = match tool_name {
                    Some(t) => format!("⚠ approve: {}", truncate_single_line(t, 16)),
                    None => "⚠ permission".to_string(),
                };
                Some((text, theme.warning, true))
            }
            Self::Stalled { .. } => Some((self.telemetry_label(), theme.warning, true)),
            Self::RunningTools {
                primary_name,
                extra_count,
                ..
            } => {
                let extra = if *extra_count > 0 {
                    format!(" (+{extra_count})")
                } else {
                    String::new()
                };
                Some((
                    format!("⚙ {}{extra}", truncate_single_line(primary_name, 16)),
                    theme.accent,
                    false,
                ))
            }
            Self::Thinking { .. } => Some((format!("{spin} thinking"), theme.accent, false)),
            Self::RunningSubagents { count, .. } => {
                let noun = if *count == 1 { "subagent" } else { "subagents" };
                Some((format!("◈ {count} {noun}"), theme.accent, false))
            }
            Self::Responding { elapsed_s } => Some((
                format!("{spin} responding · {}", format_elapsed_secs(*elapsed_s)),
                theme.accent,
                false,
            )),
            Self::Connecting { elapsed_s } => Some((
                format!("{spin} connecting · {}", format_elapsed_secs(*elapsed_s)),
                theme.accent,
                false,
            )),
            Self::WaitingForModel { elapsed_s } => Some((
                format!("{spin} waiting · {}", format_elapsed_secs(*elapsed_s)),
                theme.accent,
                false,
            )),
            Self::Error => Some(("✗ error".to_string(), theme.error, true)),
            Self::Idle => None,
        }
    }

    pub fn sidebar_cue(&self, theme: &ThemePalette) -> Option<(String, Color)> {
        match self {
            Self::Cancelling => Some((" · cancel".to_string(), theme.warning)),
            Self::PermissionRequired { .. } => Some((" · approve".to_string(), theme.warning)),
            Self::Stalled { silent_s } => Some((
                format!(" · stalled {}", format_silent_duration(*silent_s)),
                theme.warning,
            )),
            Self::RunningTools {
                primary_name,
                extra_count,
                ..
            } => {
                let extra = if *extra_count > 0 {
                    format!(" (+{extra_count})")
                } else {
                    String::new()
                };
                Some((
                    format!(" · {}{extra}", truncate_single_line(primary_name, 14)),
                    theme.muted,
                ))
            }
            Self::Thinking { .. } => Some((" · thinking".to_string(), theme.muted)),
            Self::RunningSubagents { count, .. } => Some((format!(" · {count} sub"), theme.muted)),
            Self::Responding { .. } => Some((" · responding".to_string(), theme.muted)),
            Self::Connecting { .. } => Some((" · connecting".to_string(), theme.muted)),
            Self::WaitingForModel { .. } => Some((" · waiting".to_string(), theme.muted)),
            Self::Error | Self::Idle => None,
        }
    }

    pub fn group_status_label(&self) -> String {
        match self {
            Self::Error => "error".to_string(),
            Self::Idle => "idle".to_string(),
            Self::PermissionRequired { tool_name } => match tool_name {
                Some(t) => format!("approve: {}", truncate_single_line(t, 20)),
                None => "permission".to_string(),
            },
            Self::Stalled { silent_s } => {
                format!("stalled · silent {}", format_silent_duration(*silent_s))
            }
            _ => self.telemetry_label(),
        }
    }

    pub fn switcher_badge(
        &self,
        unread: Option<UnreadBadge>,
        theme: &ThemePalette,
    ) -> Option<(String, Color, bool)> {
        match self {
            Self::Cancelling => Some((" ⊘ cancel".to_string(), theme.warning, false)),
            Self::PermissionRequired { tool_name } => {
                let text = match tool_name {
                    Some(t) => format!(" ⚠ {}", truncate_single_line(t, 12)),
                    None => " ⚠ approve".to_string(),
                };
                Some((text, theme.warning, true))
            }
            Self::Stalled { silent_s } => Some((
                format!(" ⚠ stalled {}", format_silent_duration(*silent_s)),
                theme.warning,
                true,
            )),
            Self::RunningTools {
                primary_name,
                extra_count,
                ..
            } => {
                let extra = if *extra_count > 0 {
                    format!(" (+{extra_count})")
                } else {
                    String::new()
                };
                Some((
                    format!(" ⚙ {}{extra}", truncate_single_line(primary_name, 12)),
                    theme.accent,
                    false,
                ))
            }
            Self::Thinking { .. } => Some((" ● thinking".to_string(), theme.accent, false)),
            Self::RunningSubagents { count, .. } => {
                Some((format!(" ◈ {count} sub"), theme.accent, false))
            }
            Self::Responding { .. } => Some((" ● responding".to_string(), theme.accent, false)),
            Self::Connecting { .. } => Some((" ● connecting".to_string(), theme.accent, false)),
            Self::WaitingForModel { .. } => Some((" ● waiting".to_string(), theme.accent, false)),
            Self::Error => Some((" ✗ error".to_string(), theme.error, true)),
            Self::Idle => match unread {
                Some(UnreadBadge::Attention) => Some((" !".to_string(), theme.error, true)),
                Some(UnreadBadge::Completed) => Some((" ✓".to_string(), theme.success, false)),
                None => None,
            },
        }
    }
}

pub fn format_silent_duration(silent_s: u64) -> String {
    if silent_s < 60 {
        format!("{silent_s}s")
    } else if silent_s < 3600 {
        format!("{}m", silent_s / 60)
    } else {
        format!("{}h {}m", silent_s / 3600, (silent_s % 3600) / 60)
    }
}

pub fn format_elapsed_secs(elapsed_s: u64) -> String {
    if elapsed_s < 60 {
        format!("{elapsed_s}s")
    } else if elapsed_s < 3600 {
        format!("{}m {:02}s", elapsed_s / 60, elapsed_s % 60)
    } else {
        format!("{}h {:02}m", elapsed_s / 3600, (elapsed_s % 3600) / 60)
    }
}

fn elapsed_secs_from(started_at_ms: Option<u64>, now_ms: u64) -> u64 {
    started_at_ms
        .filter(|&s| s > 0)
        .map_or(0, |s| now_ms.saturating_sub(s) / 1000)
}

fn pending_permission_tool_name(app: &App, thread_id: &str) -> Option<String> {
    app.modals
        .urgent_queue
        .iter()
        .find_map(|u| match u {
            UrgentModal::Permission(p) if p.thread_id.as_deref() == Some(thread_id) => Some(p),
            _ => None,
        })
        .or_else(|| {
            app.modals
                .deferred_permissions
                .iter()
                .find(|p| p.thread_id.as_deref() == Some(thread_id))
        })
        .and_then(|p| p.tool_name.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn active_tool_live_status(
    app: &App,
    thread_id: &str,
    tool_call_id: Option<&str>,
    tool_name: &str,
) -> Option<String> {
    let blocks = app.thread_store.thread_blocks.get(thread_id)?;
    blocks.blocks.iter().rev().find_map(|block| match block {
        TranscriptBlock::ToolCall {
            id,
            tool_name: block_name,
            completed,
            live_status,
            ..
        } if !completed => {
            let matches = match tool_call_id {
                Some(cid) => id.as_deref() == Some(cid),
                None => block_name == tool_name,
            };
            matches
                .then_some(live_status.as_deref())
                .flatten()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        }
        _ => None,
    })
}

pub fn resolve_live_thread_phase(app: &App, thread_id: &str) -> LiveThreadPhase {
    resolve_live_thread_phase_at(app, thread_id, now_epoch_ms())
}

pub(crate) fn resolve_live_thread_phase_at(
    app: &App,
    thread_id: &str,
    now_ms: u64,
) -> LiveThreadPhase {
    let raw_status = app
        .thread_store
        .thread_statuses
        .get(thread_id)
        .map(String::as_str)
        .unwrap_or("idle");
    let turn_started_ms = app
        .thread_store
        .thread_turn_started_ms
        .get(thread_id)
        .copied();

    // 1. Cancelling
    if app.thread_store.cancelling_threads.contains_key(thread_id) || raw_status == "cancelling" {
        return LiveThreadPhase::Cancelling;
    }

    // 2. PermissionRequired (must beat RunningTools)
    if app.thread_has_pending_permission(thread_id)
        || matches!(raw_status, "permission_required" | "permission")
    {
        return LiveThreadPhase::PermissionRequired {
            tool_name: pending_permission_tool_name(app, thread_id),
        };
    }

    let active_phase =
        resolve_active_busy_phase(app, thread_id, raw_status, turn_started_ms, now_ms);
    if let Some(phase) = active_phase {
        if !matches!(phase, LiveThreadPhase::RunningTools { .. }) {
            let last_active_ms = app
                .thread_store
                .thread_last_acp_activity_ms
                .get(thread_id)
                .copied()
                .filter(|&ms| ms > 0)
                .or_else(|| turn_started_ms.filter(|&ms| ms > 0));
            if let Some(last_ms) = last_active_ms {
                let silent_ms = now_ms.saturating_sub(last_ms);
                if silent_ms >= DEFAULT_TURN_STALL_THRESHOLD_MS {
                    return LiveThreadPhase::Stalled {
                        silent_s: silent_ms / 1000,
                    };
                }
            }
        }
        return phase;
    }

    // 9. Error / Idle
    if raw_status == "error" {
        LiveThreadPhase::Error
    } else {
        LiveThreadPhase::Idle
    }
}

fn resolve_active_busy_phase(
    app: &App,
    thread_id: &str,
    raw_status: &str,
    turn_started_ms: Option<u64>,
    now_ms: u64,
) -> Option<LiveThreadPhase> {
    // 3. RunningTools (from thread_active_tools or fallback thread_active_tool)
    if let Some(tools) = app
        .thread_store
        .thread_active_tools
        .get(thread_id)
        .filter(|v| !v.is_empty())
    {
        if let Some(primary) = tools.last() {
            let primary_name = {
                let trimmed = primary.tool_name.trim();
                if trimmed.is_empty() {
                    "tool".to_string()
                } else {
                    trimmed.to_string()
                }
            };
            let summary = primary
                .summary
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let live_status = active_tool_live_status(
                app,
                thread_id,
                primary.tool_call_id.as_deref(),
                &primary.tool_name,
            );
            let started = if primary.started_at_ms > 0 {
                Some(primary.started_at_ms)
            } else {
                turn_started_ms
            };
            return Some(LiveThreadPhase::RunningTools {
                primary_name,
                summary,
                extra_count: tools.len().saturating_sub(1),
                live_status,
                elapsed_s: elapsed_secs_from(started, now_ms),
            });
        }
    }
    if let Some(tool_name) = app
        .thread_store
        .thread_active_tool
        .get(thread_id)
        .and_then(|t| t.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(LiveThreadPhase::RunningTools {
            primary_name: tool_name.to_string(),
            summary: None,
            extra_count: 0,
            live_status: active_tool_live_status(app, thread_id, None, tool_name),
            elapsed_s: elapsed_secs_from(turn_started_ms, now_ms),
        });
    }

    // 4. Thinking
    let thought_snippet = app
        .thread_store
        .thread_thoughts
        .get(thread_id)
        .map(String::as_str)
        .filter(|t| !t.trim().is_empty())
        .map(|t| tail_single_line(t, 24))
        .filter(|s| !s.is_empty());
    if thought_snippet.is_some() || raw_status == "thinking" {
        return Some(LiveThreadPhase::Thinking {
            snippet: thought_snippet,
            elapsed_s: elapsed_secs_from(turn_started_ms, now_ms),
        });
    }

    // 5. RunningSubagents
    if let Some(subagents) = app.thread_store.thread_subagents.get(thread_id) {
        let mut count = 0usize;
        let mut primary_activity: Option<String> = None;
        let mut earliest_start: Option<u64> = None;
        for sa in subagents
            .iter()
            .filter(|s| s.status == SubagentStatus::Running)
        {
            count += 1;
            if primary_activity.is_none() {
                primary_activity = sa
                    .activity
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
            }
            if sa.started_at_ms > 0 {
                earliest_start = Some(match earliest_start {
                    Some(prev) => prev.min(sa.started_at_ms),
                    None => sa.started_at_ms,
                });
            }
        }
        if count > 0 {
            return Some(LiveThreadPhase::RunningSubagents {
                count,
                primary_activity,
                elapsed_s: elapsed_secs_from(earliest_start.or(turn_started_ms), now_ms),
            });
        }
    }

    // 6. Responding
    if app
        .thread_store
        .streaming_assistant_threads
        .contains(thread_id)
    {
        return Some(LiveThreadPhase::Responding {
            elapsed_s: elapsed_secs_from(turn_started_ms, now_ms),
        });
    }

    // 7. Connecting
    if raw_status == "connecting" {
        return Some(LiveThreadPhase::Connecting {
            elapsed_s: elapsed_secs_from(turn_started_ms, now_ms),
        });
    }

    // 8. WaitingForModel
    if matches!(raw_status, "waiting" | "streaming" | "executing") {
        return Some(LiveThreadPhase::WaitingForModel {
            elapsed_s: elapsed_secs_from(turn_started_ms, now_ms),
        });
    }

    None
}

pub fn plan_progress_label(app: &App, thread_id: &str) -> Option<(String, String, bool)> {
    let plan = app
        .thread_store
        .thread_plans
        .get(thread_id)
        .filter(|p| !p.is_empty())?;
    let total = plan.len();
    let done = plan
        .iter()
        .filter(|e| e.status == PlanEntryStatus::Completed)
        .count();
    let is_active = plan.iter().any(|e| {
        matches!(
            e.status,
            PlanEntryStatus::InProgress | PlanEntryStatus::Pending
        )
    });
    let in_progress = plan
        .iter()
        .find(|e| e.status == PlanEntryStatus::InProgress)
        .map(|e| e.content.trim())
        .filter(|s| !s.is_empty());
    let compact = format!("{done}/{total}");
    let full = match in_progress {
        Some(step) => format!("plan {done}/{total}: {}", truncate_single_line(step, 20)),
        None => format!("plan {done}/{total}"),
    };
    Some((full, compact, is_active))
}

#[cfg(test)]
#[path = "live_phase_tests.rs"]
mod tests;
