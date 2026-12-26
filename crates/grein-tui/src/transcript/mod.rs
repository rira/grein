mod cards;
mod pane;
mod render;
mod render_tools;

pub use pane::{MessageRole, TranscriptMessage, TranscriptPane};
pub(crate) use render::{extract_last_fenced_code_block, format_compact_tokens};
use render_tools::render_tool_call_group;

use crate::markdown::WrappableLine;
use crate::theme::{ThemePalette, ThemePreset};
use ratatui::text::Line;

use render::{
    clean_summary, render_block_with_theme_tagged, shell_output_line_count,
    starts_with_code_fence, strip_ansi_sequences, trim_trailing_newlines, trimmed_line_count,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TranscriptViewport {
    pub scroll_offset: usize,
    pub max_scroll: usize,
    pub auto_scroll: bool,
}

impl Default for TranscriptViewport {
    fn default() -> Self {
        Self {
            scroll_offset: 0,
            max_scroll: 0,
            auto_scroll: true,
        }
    }
}

impl TranscriptViewport {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn scroll_offset(&self) -> usize {
        self.scroll_offset
    }

    pub fn max_scroll(&self) -> usize {
        self.max_scroll
    }

    pub fn auto_scroll(&self) -> bool {
        self.auto_scroll
    }

    pub fn set_max_scroll(&mut self, max_scroll: usize) {
        let was_at_bottom =
            self.auto_scroll || (self.max_scroll > 0 && self.scroll_offset >= self.max_scroll);
        self.max_scroll = max_scroll;
        if was_at_bottom {
            self.scroll_offset = max_scroll;
        } else {
            self.scroll_offset = self.scroll_offset.min(max_scroll);
        }
        if max_scroll > 0 && self.scroll_offset >= max_scroll {
            self.auto_scroll = true;
        }
    }

    pub fn scroll_up(&mut self, lines: usize) {
        if lines == 0 {
            return;
        }
        self.scroll_offset = self.scroll_offset.saturating_sub(lines);
        self.auto_scroll = self.max_scroll == 0;
    }

    pub fn scroll_down(&mut self, lines: usize) {
        if lines == 0 {
            return;
        }
        self.scroll_offset = self
            .scroll_offset
            .saturating_add(lines)
            .min(self.max_scroll);
        self.auto_scroll = self.scroll_offset >= self.max_scroll;
    }

    pub fn scroll_to_top(&mut self) {
        self.scroll_offset = 0;
        self.auto_scroll = self.max_scroll == 0;
    }

    pub fn scroll_to_bottom(&mut self) {
        self.scroll_offset = self.max_scroll;
        self.auto_scroll = true;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UserTurnStatus {
    Active,
    #[default]
    Completed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TranscriptBlock {
    UserTurn {
        content: String,
        node_id: Option<String>,
        status: UserTurnStatus,
    },
    AssistantMarkdown {
        content: String,
    },
    ToolCall {
        id: Option<String>,
        tool_name: String,
        summary: Option<String>,
        output: String,
        completed: bool,
        is_error: bool,
        collapsed: bool,
        started_at_ms: Option<u64>,
        completed_at_ms: Option<u64>,
        live_status: Option<String>,
    },
    ShellExecution {
        command: String,
        stdout: String,
        stderr: String,
        exit_code: Option<i32>,
        collapsed: bool,
    },
    JoinNote {
        text: String,
    },
    JoinLandmark {
        source: String,
        diff_stats: Option<(usize, usize)>,
        summary: String,
    },
    TurnReceipt {
        elapsed_ms: u64,
        tool_count: usize,
        ctx_delta_tokens: Option<u64>,
        billed_tokens: Option<u64>,
    },
    TurnCancelled {
        reason: Option<String>,
        elapsed_ms: u64,
    },
    ErrorNotice {
        message: String,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThreadTranscript {
    pub blocks: Vec<TranscriptBlock>,
}

fn is_attachment_placeholder(s: &str) -> bool {
    let t = s.trim();
    t.starts_with('[')
        && t.ends_with(" image attachment(s)]")
        && t[1..t.len() - " image attachment(s)]".len()]
            .parse::<usize>()
            .is_ok_and(|n| n > 0)
}

fn matches_local_user_turn_content(
    block_content: &str,
    raw_content: &str,
    display_content: &str,
) -> bool {
    block_content == display_content
        || block_content == raw_content
        || block_content.trim() == raw_content.trim()
        || (block_content.trim().is_empty() && is_attachment_placeholder(display_content))
}

impl ThreadTranscript {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    pub fn clear(&mut self) {
        self.blocks.clear();
    }

    pub fn push_user(&mut self, content: impl Into<String>) {
        self.push_user_with_status(content, None, UserTurnStatus::Completed);
    }

    pub fn push_user_with_status(
        &mut self,
        content: impl Into<String>,
        node_id: Option<String>,
        status: UserTurnStatus,
    ) {
        if status == UserTurnStatus::Active {
            self.clear_active_user_turns();
        }
        self.blocks.push(TranscriptBlock::UserTurn {
            content: content.into(),
            node_id,
            status,
        });
    }

    pub fn clear_active_user_turns(&mut self) {
        for block in &mut self.blocks {
            if let TranscriptBlock::UserTurn { status, .. } = block {
                if *status == UserTurnStatus::Active {
                    *status = UserTurnStatus::Completed;
                }
            }
        }
    }

    pub fn active_user_node_id(&self) -> Option<&str> {
        self.blocks.iter().rev().find_map(|block| match block {
            TranscriptBlock::UserTurn {
                node_id: Some(id),
                status: UserTurnStatus::Active,
                ..
            } => Some(id.as_str()),
            _ => None,
        })
    }

    pub fn has_user_turn_node_id(&self, target_node_id: &str) -> bool {
        self.blocks.iter().any(|block| {
            matches!(
                block,
                TranscriptBlock::UserTurn {
                    node_id: Some(id),
                    ..
                } if id == target_node_id
            )
        })
    }

    pub fn activate_user_turn_by_node_id(&mut self, target_node_id: &str) -> bool {
        let mut found = false;
        for block in &mut self.blocks {
            if let TranscriptBlock::UserTurn {
                node_id, status, ..
            } = block
            {
                if node_id.as_deref() == Some(target_node_id) {
                    *status = UserTurnStatus::Active;
                    found = true;
                } else if *status == UserTurnStatus::Active {
                    *status = UserTurnStatus::Completed;
                }
            }
        }
        found
    }

    pub fn bind_pending_local_user_turn(
        &mut self,
        user_node_id: &str,
        raw_content: &str,
        display_content: &str,
    ) -> bool {
        let matched_idx = self.blocks.iter().rposition(|block| {
            matches!(
                block,
                TranscriptBlock::UserTurn {
                    node_id: None,
                    content,
                    ..
                } if matches_local_user_turn_content(content, raw_content, display_content)
            )
        });
        let Some(idx) = matched_idx else {
            return false;
        };
        self.clear_active_user_turns();
        if let Some(TranscriptBlock::UserTurn {
            node_id, status, ..
        }) = self.blocks.get_mut(idx)
        {
            *node_id = Some(user_node_id.to_string());
            *status = UserTurnStatus::Active;
            true
        } else {
            false
        }
    }

    pub fn remove_unconfirmed_local_user_turn(
        &mut self,
        raw_content: &str,
        display_content: &str,
    ) -> bool {
        let matched_idx = self.blocks.iter().rposition(|block| {
            matches!(
                block,
                TranscriptBlock::UserTurn {
                    node_id: None,
                    content,
                    ..
                } if matches_local_user_turn_content(content, raw_content, display_content)
            )
        });
        if let Some(idx) = matched_idx {
            self.blocks.remove(idx);
            true
        } else {
            false
        }
    }

    pub fn append_assistant_chunk(&mut self, chunk: &str) {
        if let Some(TranscriptBlock::AssistantMarkdown { content }) = self.blocks.last_mut() {
            content.push_str(chunk);
        } else if !chunk.is_empty() {
            self.blocks.push(TranscriptBlock::AssistantMarkdown {
                content: chunk.to_string(),
            });
        }
    }

    pub fn start_tool_call(
        &mut self,
        id: Option<String>,
        tool_name: impl Into<String>,
        summary: Option<String>,
        started_at_ms: Option<u64>,
    ) {
        let tool_name = tool_name.into();
        if let Some(ref target_id) = id {
            if let Some(TranscriptBlock::ToolCall {
                tool_name: existing_name,
                summary: existing_summary,
                started_at_ms: existing_started,
                ..
            }) = self
                .blocks
                .iter_mut()
                .rev()
                .take_while(|b| !matches!(b, TranscriptBlock::UserTurn { .. }))
                .find(|block| {
                    matches!(
                        block,
                        TranscriptBlock::ToolCall {
                            id: Some(existing_id),
                            ..
                        } if existing_id == target_id
                    )
                })
            {
                if !tool_name.trim().is_empty() {
                    *existing_name = tool_name;
                }
                if let Some(sum) = summary.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
                    *existing_summary = Some(sum);
                }
                if started_at_ms.is_some() && existing_started.is_none() {
                    *existing_started = started_at_ms;
                }
                return;
            }
        }
        self.blocks.push(TranscriptBlock::ToolCall {
            id,
            tool_name,
            summary,
            output: String::new(),
            completed: false,
            is_error: false,
            collapsed: false,
            started_at_ms,
            completed_at_ms: None,
            live_status: None,
        });
    }

    pub fn update_tool_call(
        &mut self,
        id: Option<&str>,
        tool_name: &str,
        status: Option<&str>,
        summary: Option<&str>,
        output: Option<&str>,
    ) {
        let matched = self.blocks.iter_mut().rev().find(|block| match block {
            TranscriptBlock::ToolCall {
                id: block_id,
                tool_name: block_tool,
                completed,
                ..
            } if !*completed => match id {
                Some(target_id) => block_id.as_deref() == Some(target_id),
                None => block_tool == tool_name,
            },
            _ => false,
        });

        if let Some(TranscriptBlock::ToolCall {
            summary: existing_summary,
            output: existing_output,
            live_status,
            ..
        }) = matched
        {
            if let Some(st) = status.map(str::trim).filter(|s| !s.is_empty()) {
                *live_status = Some(st.to_string());
            }
            if let Some(sum) = summary.map(str::trim).filter(|s| !s.is_empty()) {
                *existing_summary = Some(sum.to_string());
            }
            if let Some(out) = output {
                if !out.is_empty() {
                    *existing_output = out.to_string();
                }
            }
        }
    }

    pub fn complete_tool_call(
        &mut self,
        id: Option<&str>,
        tool_name: &str,
        output: impl Into<String>,
        is_error: bool,
        completed_at_ms: Option<u64>,
    ) {
        let output = output.into();
        let collapsed = !is_error;
        let matched = self.blocks.iter_mut().rev().find(|block| match block {
            TranscriptBlock::ToolCall {
                id: block_id,
                tool_name: block_tool,
                completed,
                ..
            } if !*completed => match id {
                Some(target_id) => block_id.as_deref() == Some(target_id),
                None => block_tool == tool_name,
            },
            _ => false,
        });

        if let Some(TranscriptBlock::ToolCall {
            output: existing_output,
            completed,
            is_error: existing_err,
            collapsed: existing_collapsed,
            completed_at_ms: existing_completed_at,
            live_status,
            ..
        }) = matched
        {
            *existing_output = output;
            *completed = true;
            *existing_err = is_error;
            *existing_collapsed = collapsed;
            *existing_completed_at = completed_at_ms;
            *live_status = None;
        } else {
            self.blocks.push(TranscriptBlock::ToolCall {
                id: id.map(str::to_string),
                tool_name: tool_name.to_string(),
                summary: None,
                output,
                completed: true,
                is_error,
                collapsed,
                started_at_ms: None,
                completed_at_ms,
                live_status: None,
            });
        }
    }

    pub fn push_shell_pending(&mut self, command: impl Into<String>) {
        self.blocks.push(TranscriptBlock::ShellExecution {
            command: command.into(),
            stdout: String::new(),
            stderr: String::new(),
            exit_code: None,
            collapsed: false,
        });
    }

    pub fn complete_shell(
        &mut self,
        command: &str,
        stdout: String,
        stderr: String,
        exit_code: i32,
    ) {
        let collapsed = shell_output_line_count(&stdout, &stderr) > 24;
        let matched = self.blocks.iter_mut().rev().find(|block| match block {
            TranscriptBlock::ShellExecution {
                command: block_cmd,
                exit_code: block_exit,
                ..
            } => block_exit.is_none() && block_cmd == command,
            _ => false,
        });

        if let Some(TranscriptBlock::ShellExecution {
            stdout: existing_stdout,
            stderr: existing_stderr,
            exit_code: existing_exit,
            collapsed: existing_collapsed,
            ..
        }) = matched
        {
            *existing_stdout = stdout;
            *existing_stderr = stderr;
            *existing_exit = Some(exit_code);
            *existing_collapsed = collapsed;
        } else {
            self.blocks.push(TranscriptBlock::ShellExecution {
                command: command.to_string(),
                stdout,
                stderr,
                exit_code: Some(exit_code),
                collapsed,
            });
        }
    }

    pub fn push_join_note(&mut self, text: impl Into<String>) {
        self.blocks.push(TranscriptBlock::JoinNote { text: text.into() });
    }

    pub fn push_join_landmark(
        &mut self,
        source: impl Into<String>,
        diff_stats: Option<(usize, usize)>,
        summary: impl Into<String>,
    ) {
        self.blocks.push(TranscriptBlock::JoinLandmark {
            source: source.into(),
            diff_stats,
            summary: summary.into(),
        });
    }

    pub fn push_turn_receipt(
        &mut self,
        elapsed_ms: u64,
        tool_count: usize,
        ctx_delta_tokens: Option<u64>,
        billed_tokens: Option<u64>,
    ) {
        self.blocks.push(TranscriptBlock::TurnReceipt {
            elapsed_ms,
            tool_count,
            ctx_delta_tokens,
            billed_tokens,
        });
    }

    pub fn push_turn_cancelled(&mut self, reason: Option<String>, elapsed_ms: u64) {
        self.blocks.push(TranscriptBlock::TurnCancelled {
            reason,
            elapsed_ms,
        });
    }

    pub fn cancel_unfinished_tools(&mut self) -> usize {
        let mut closed = 0usize;
        for block in &mut self.blocks {
            if let TranscriptBlock::ToolCall {
                completed,
                collapsed,
                live_status,
                ..
            } = block
            {
                if !*completed {
                    *completed = true;
                    *collapsed = true;
                    *live_status = Some("cancelled".to_string());
                    closed += 1;
                }
            }
        }
        closed
    }

    pub fn has_output_since_last_user_turn(&self) -> bool {
        self.blocks
            .iter()
            .rev()
            .take_while(|b| !matches!(b, TranscriptBlock::UserTurn { .. }))
            .any(|b| match b {
                TranscriptBlock::AssistantMarkdown { content } => !content.trim().is_empty(),
                TranscriptBlock::ToolCall { .. } | TranscriptBlock::ShellExecution { .. } => true,
                _ => false,
            })
    }

    pub fn push_error(&mut self, message: impl Into<String>) {
        self.blocks.push(TranscriptBlock::ErrorNotice {
            message: message.into(),
        });
    }

    pub fn toggle_all_collapsible(&mut self) -> bool {
        let has_grouped_collapsed_tools = self.blocks.windows(2).any(|w| {
            matches!(
                w,
                [
                    TranscriptBlock::ToolCall {
                        completed: true,
                        collapsed: true,
                        ..
                    },
                    TranscriptBlock::ToolCall {
                        completed: true,
                        collapsed: true,
                        ..
                    }
                ]
            )
        });
        let any_collapsed = has_grouped_collapsed_tools
            || self.blocks.iter().any(|block| match block {
                TranscriptBlock::ToolCall {
                    completed,
                    output,
                    collapsed,
                    ..
                } => *collapsed && *completed && !trim_trailing_newlines(output).is_empty(),
                TranscriptBlock::ShellExecution {
                    stdout,
                    stderr,
                    exit_code,
                    collapsed,
                    ..
                } => {
                    *collapsed
                        && exit_code.is_some()
                        && shell_output_line_count(stdout, stderr) > 0
                }
                _ => false,
            });

        if any_collapsed {
            for block in &mut self.blocks {
                match block {
                    TranscriptBlock::ToolCall { collapsed, .. }
                    | TranscriptBlock::ShellExecution { collapsed, .. } => {
                        *collapsed = false;
                    }
                    _ => {}
                }
            }
            true
        } else {
            for block in &mut self.blocks {
                match block {
                    TranscriptBlock::ToolCall {
                        completed,
                        is_error,
                        output,
                        collapsed,
                        ..
                    } if *completed => {
                        let line_count = trimmed_line_count(output);
                        if !*is_error || line_count > 1 || output.len() > 320 {
                            *collapsed = true;
                        }
                    }
                    TranscriptBlock::ShellExecution {
                        stdout,
                        stderr,
                        exit_code,
                        collapsed,
                        ..
                    } if exit_code.is_some() && shell_output_line_count(stdout, stderr) > 1 => {
                        *collapsed = true;
                    }
                    _ => {}
                }
            }
            false
        }
    }

    pub fn latest_assistant_text(&self) -> Option<String> {
        self.blocks.iter().rev().find_map(|block| match block {
            TranscriptBlock::AssistantMarkdown { content } if !content.trim().is_empty() => {
                Some(content.clone())
            }
            _ => None,
        })
    }

    pub fn latest_code_block(&self) -> Option<String> {
        let mut last_code: Option<String> = None;
        for block in &self.blocks {
            if let TranscriptBlock::AssistantMarkdown { content } = block {
                extract_last_fenced_code_block(content, &mut last_code);
            }
        }
        last_code
    }

    pub fn full_plain_text(&self) -> String {
        let mut parts = Vec::new();
        for block in &self.blocks {
            match block {
                TranscriptBlock::UserTurn { content, .. } => {
                    let clean = trim_trailing_newlines(content);
                    let mut out = String::new();
                    for (idx, line) in clean.split('\n').enumerate() {
                        if idx > 0 {
                            out.push('\n');
                            out.push_str("  ");
                        } else {
                            out.push_str("❯ ");
                        }
                        out.push_str(line.trim_end_matches('\r'));
                    }
                    parts.push(out);
                }
                TranscriptBlock::AssistantMarkdown { content } => {
                    let clean = trim_trailing_newlines(content);
                    if clean.trim().is_empty() {
                        parts.push("✦".to_string());
                    } else if starts_with_code_fence(clean) {
                        parts.push(format!("✦\n{clean}"));
                    } else {
                        parts.push(format!("✦ {clean}"));
                    }
                }
                TranscriptBlock::ToolCall {
                    tool_name,
                    summary,
                    output,
                    completed,
                    is_error,
                    live_status,
                    ..
                } => {
                    let mut out = if !*completed {
                        format!("⚙ {tool_name}")
                    } else {
                        let status = if live_status.as_deref() == Some("cancelled") {
                            "⊘"
                        } else if *is_error {
                            "✗"
                        } else {
                            "✓"
                        };
                        format!("{status} {tool_name}")
                    };
                    if let Some(sum) = clean_summary(summary.as_deref()) {
                        out.push_str(&format!(" ({sum})"));
                    }
                    let clean_out = trim_trailing_newlines(output);
                    if *completed && !clean_out.is_empty() {
                        out.push('\n');
                        out.push_str(clean_out);
                    }
                    parts.push(out);
                }
                TranscriptBlock::ShellExecution {
                    command,
                    stdout,
                    stderr,
                    exit_code,
                    ..
                } => {
                    let mut out = match exit_code {
                        Some(code) => format!("$ {command} (exit {code})"),
                        None => format!("$ {command}"),
                    };
                    let clean_out = strip_ansi_sequences(trim_trailing_newlines(stdout));
                    let clean_err = strip_ansi_sequences(trim_trailing_newlines(stderr));
                    if !clean_out.is_empty() {
                        out.push('\n');
                        out.push_str(&clean_out);
                    }
                    if !clean_err.is_empty() {
                        out.push_str("\n[stderr]\n");
                        out.push_str(&clean_err);
                    }
                    parts.push(out);
                }
                TranscriptBlock::JoinNote { text } => {
                    parts.push(format!("↳ {}", trim_trailing_newlines(text)));
                }
                TranscriptBlock::JoinLandmark {
                    source,
                    diff_stats,
                    summary,
                } => {
                    parts.push(cards::format_join_landmark_plain(
                        source,
                        *diff_stats,
                        summary,
                    ));
                }
                TranscriptBlock::TurnReceipt {
                    elapsed_ms,
                    tool_count,
                    ctx_delta_tokens,
                    billed_tokens,
                } => {
                    parts.push(cards::format_turn_receipt_text(
                        *elapsed_ms,
                        *tool_count,
                        *ctx_delta_tokens,
                        *billed_tokens,
                    ));
                }
                TranscriptBlock::TurnCancelled { reason, elapsed_ms } => {
                    parts.push(cards::format_turn_cancelled_text(
                        reason.as_deref(),
                        *elapsed_ms,
                    ));
                }
                TranscriptBlock::ErrorNotice { message } => {
                    parts.push(format!("✗ Error: {}", trim_trailing_newlines(message)));
                }
            }
        }
        parts.join("\n\n")
    }

    pub fn render_lines(&self, width: usize) -> Vec<Line<'static>> {
        let ansi = ThemePalette::from_preset(ThemePreset::Ansi);
        self.render_lines_with_theme(width, &ansi)
    }

    pub fn render_lines_with_theme(
        &self,
        width: usize,
        theme: &ThemePalette,
    ) -> Vec<Line<'static>> {
        self.render_lines_with_options(width, theme, true)
    }

    pub fn render_lines_with_options(
        &self,
        width: usize,
        theme: &ThemePalette,
        show_turn_receipts: bool,
    ) -> Vec<Line<'static>> {
        self.render_tagged_lines_with_options(width, theme, show_turn_receipts)
            .into_iter()
            .map(|w| w.line)
            .collect()
    }

    pub(crate) fn can_split_prefix_tail(&self) -> bool {
        let len = self.blocks.len();
        len >= 2
            && !(is_collapsed_completed_tool(&self.blocks[len - 2])
                && is_collapsed_completed_tool(&self.blocks[len - 1]))
    }

    pub(crate) fn tail_needs_leading_blank(
        prefix_blocks: &[TranscriptBlock],
        tail_block: &TranscriptBlock,
        show_turn_receipts: bool,
    ) -> bool {
        if !show_turn_receipts && matches!(tail_block, TranscriptBlock::TurnReceipt { .. }) {
            return false;
        }
        let Some(prev) = prefix_blocks
            .iter()
            .rev()
            .find(|b| show_turn_receipts || !matches!(b, TranscriptBlock::TurnReceipt { .. }))
        else {
            return false;
        };
        let prev_compact_tool = matches!(
            prev,
            TranscriptBlock::ToolCall {
                completed,
                collapsed,
                ..
            } if !*completed || *collapsed
        );
        let cur_is_tool = matches!(tail_block, TranscriptBlock::ToolCall { .. });
        let cur_is_receipt = matches!(
            tail_block,
            TranscriptBlock::TurnReceipt { .. } | TranscriptBlock::TurnCancelled { .. }
        );
        !(prev_compact_tool && cur_is_tool) && !cur_is_receipt
    }

    pub(crate) fn render_tagged_lines_with_options(
        &self,
        width: usize,
        theme: &ThemePalette,
        show_turn_receipts: bool,
    ) -> Vec<WrappableLine> {
        Self::render_tagged_slice_with_options(&self.blocks, width, theme, show_turn_receipts)
    }

    pub(crate) fn render_tagged_slice_with_options(
        blocks: &[TranscriptBlock],
        width: usize,
        theme: &ThemePalette,
        show_turn_receipts: bool,
    ) -> Vec<WrappableLine> {
        let mut out = Vec::new();
        let mut prev_visible: Option<&TranscriptBlock> = None;
        let mut idx = 0usize;
        while idx < blocks.len() {
            if !show_turn_receipts && matches!(blocks[idx], TranscriptBlock::TurnReceipt { .. }) {
                idx += 1;
                continue;
            }
            if let Some(prev) = prev_visible {
                let prev_compact_tool = matches!(
                    prev,
                    TranscriptBlock::ToolCall {
                        completed,
                        collapsed,
                        ..
                    } if !*completed || *collapsed
                );
                let cur_is_tool = matches!(blocks[idx], TranscriptBlock::ToolCall { .. });
                let cur_is_receipt = matches!(
                    blocks[idx],
                    TranscriptBlock::TurnReceipt { .. } | TranscriptBlock::TurnCancelled { .. }
                );
                if !(prev_compact_tool && cur_is_tool) && !cur_is_receipt {
                    out.push(WrappableLine::plain(Line::raw("")));
                }
            }

            if is_collapsed_completed_tool(&blocks[idx]) {
                let mut end = idx + 1;
                while end < blocks.len() && is_collapsed_completed_tool(&blocks[end]) {
                    end += 1;
                }
                if end - idx >= 2 {
                    let mut group_lines = Vec::new();
                    render_tool_call_group(&blocks[idx..end], width, theme, &mut group_lines);
                    out.extend(group_lines.into_iter().map(WrappableLine::plain));
                    prev_visible = Some(&blocks[end - 1]);
                    idx = end;
                    continue;
                }
            }

            render_block_with_theme_tagged(&blocks[idx], width, theme, &mut out);
            prev_visible = Some(&blocks[idx]);
            idx += 1;
        }
        out
    }
}

fn is_collapsed_completed_tool(block: &TranscriptBlock) -> bool {
    matches!(
        block,
        TranscriptBlock::ToolCall {
            completed: true,
            collapsed: true,
            ..
        }
    )
}

#[cfg(test)]
mod tests_render;
