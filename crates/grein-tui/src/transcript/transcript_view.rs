use ratatui::text::Line;

use crate::markdown::WrappableLine;
use crate::theme::{ThemePalette, ThemePreset};

use super::cards;
use super::render::{
    clean_summary, render_block_with_theme_tagged, starts_with_code_fence, strip_ansi_sequences,
    trim_trailing_newlines,
};
use super::render_tools::render_tool_call_group;
use super::{ThreadTranscript, TranscriptBlock};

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

impl ThreadTranscript {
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
