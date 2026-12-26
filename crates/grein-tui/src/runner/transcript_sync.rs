use grein_core::model::{AuthorRole, ThreadId};
use crate::split::SplitState;

pub use crate::status::now_epoch_ms;

use crate::state::COMMAND_SPECS;
use crate::app::render_cache::StatusNoticeKind;
use crate::app::{AnchorItem, App, AppAction, ThreadItem};
use crate::engine_port::{AgentSlashCommand, HydratedTurn, QueuedTurnSummary};
use crate::transcript::{ThreadTranscript, TranscriptBlock, UserTurnStatus};

use super::tree_order::rebuild_tree_nodes;

pub(super) const USER_PREFIX: &str = "# User: ";
pub(super) const USER_EMPTY_MARKER: &str = "# User:";
pub(super) const AGENT_HEADER: &str = "## Agent (agy)";
pub(super) const ASSISTANT_HEADER: &str = "## Assistant";

fn strip_user_marker(line: &str) -> Option<&str> {
    line.strip_prefix(USER_PREFIX)
        .or_else(|| (line.trim() == USER_EMPTY_MARKER).then_some(""))
}

fn has_open_agent_turn(transcript: &str) -> bool {
    let mut active_fence: Option<(char, usize)> = None;
    let mut last_is_agent = false;

    for line in transcript.lines() {
        if let Some((fc, fl)) = active_fence {
            if crate::markdown::is_closing_fence_for(line.trim(), fc, fl) {
                active_fence = None;
            }
            continue;
        }
        if strip_user_marker(line).is_some() {
            last_is_agent = false;
            if let Some(rest) = strip_user_marker(line) {
                if let Some((fc, fl, _)) = crate::markdown::parse_opening_fence(rest) {
                    active_fence = Some((fc, fl));
                }
            }
        } else if line == AGENT_HEADER {
            last_is_agent = true;
        } else if let Some((fc, fl, _)) = crate::markdown::parse_opening_fence(line) {
            active_fence = Some((fc, fl));
        }
    }
    last_is_agent
}

/// Structured view of the transcript: ordered (role, content) turns.
pub fn collect_turns(transcript: &str) -> Vec<(AuthorRole, String)> {
    let mut turns: Vec<(AuthorRole, String)> = Vec::new();
    let mut current: Option<(AuthorRole, String)> = None;
    let mut active_fence: Option<(char, usize)> = None;

    for line in transcript.lines() {
        if let Some((fc, fl)) = active_fence {
            if let Some((_, content)) = current.as_mut() {
                if !content.is_empty() {
                    content.push('\n');
                }
                content.push_str(line);
            }
            if crate::markdown::is_closing_fence_for(line.trim(), fc, fl) {
                active_fence = None;
            }
            continue;
        }

        if let Some(rest) = strip_user_marker(line) {
            if let Some((role, content)) = current.take() {
                turns.push((role, content.trim().to_string()));
            }
            current = Some((AuthorRole::User, rest.to_string()));
            if let Some((fc, fl, _)) = crate::markdown::parse_opening_fence(rest) {
                active_fence = Some((fc, fl));
            }
        } else if line == AGENT_HEADER || line == ASSISTANT_HEADER {
            if let Some((role, content)) = current.take() {
                turns.push((role, content.trim().to_string()));
            }
            current = Some((AuthorRole::Assistant, String::new()));
        } else if let Some((_, content)) = current.as_mut() {
            if !content.is_empty() {
                content.push('\n');
            }
            content.push_str(line);
            if let Some((fc, fl, _)) = crate::markdown::parse_opening_fence(line) {
                active_fence = Some((fc, fl));
            }
        }
    }
    if let Some((role, content)) = current.take() {
        turns.push((role, content.trim().to_string()));
    }
    turns
}

pub fn render_node(role: &AuthorRole, content: &str) -> String {
    match role {
        AuthorRole::User => {
            let trimmed = content.trim_start();
            if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
                format!("{USER_EMPTY_MARKER}\n{content}\n\n")
            } else {
                format!("{USER_PREFIX}{content}\n\n")
            }
        }
        _ => format!("{AGENT_HEADER}\n{content}\n\n"),
    }
}

pub(super) fn prune_split_for_threads(
    mut split: SplitState,
    threads: &[ThreadItem],
    active_thread_id: &str,
) -> SplitState {
    if !split.is_split() {
        return if active_thread_id.is_empty() {
            SplitState::default()
        } else {
            SplitState::with_active_stage(active_thread_id)
        };
    }
    let prev_focused_tid = split.focused_thread_id().map(str::to_string);
    let stage_was_focused = split.is_stage_focused();
    let stale_pins: Vec<String> = split
        .pinned
        .iter()
        .filter(|id| !threads.iter().any(|t| t.id == **id))
        .cloned()
        .collect();
    for id in stale_pins {
        split.remove_thread(&id);
    }
    let active_stage_deleted = split
        .active_stage
        .as_deref()
        .is_some_and(|id| !threads.iter().any(|t| t.id == id));
    if active_stage_deleted {
        split.active_stage = (!active_thread_id.is_empty() && !split.is_pinned(active_thread_id))
            .then(|| active_thread_id.to_string());
    }
    if !split.is_split() {
        return if active_thread_id.is_empty() {
            SplitState::default()
        } else {
            SplitState::with_active_stage(active_thread_id)
        };
    }
    let prev_focused_deleted = prev_focused_tid
        .as_deref()
        .is_some_and(|id| !threads.iter().any(|t| t.id == id));
    let pane_count = split.pane_count();
    split.stage_slot = split.stage_slot.min(pane_count.saturating_sub(1));
    if active_stage_deleted && (stage_was_focused || split.is_stage_focused()) {
        if let Some(pinned_slot) = split.pinned_slot_for_thread(active_thread_id) {
            split.focused_pane = pinned_slot;
        }
    }
    if split.focused_pane.index() >= pane_count
        || split.focused_thread_id().is_none()
        || prev_focused_deleted
        || active_stage_deleted
    {
        split.align_focus_with_active((!active_thread_id.is_empty()).then_some(active_thread_id));
    }
    split.clear_transient_hit_state();
    split.split_main_area = None;
    split
}

pub(super) fn ensure_paragraph_break(buf: &mut String) {
    if !buf.is_empty() {
        if !buf.ends_with('\n') {
            buf.push('\n');
        }
        if !buf.ends_with("\n\n") {
            buf.push('\n');
        }
    }
}

pub(super) fn strip_trailing_shell_stub(buf: &mut String, command: &str) {
    let trimmed_end = buf.trim_end();
    let stub = format!("> $ {command}");
    if let Some(prefix) = trimmed_end.strip_suffix(&stub) {
        if prefix.is_empty() || prefix.ends_with('\n') {
            let clean_len = prefix.trim_end_matches(['\r', '\n']).len();
            buf.truncate(clean_len);
        }
    }
}


pub(super) fn parse_anchors_for_transcript(transcript: &str) -> Vec<AnchorItem> {
    grein_core::anchor::parse_anchors(transcript)
        .into_iter()
        .filter(|a| {
            let raw = transcript
                .get(a.byte_range.clone())
                .map(str::trim)
                .unwrap_or("");
            !raw.starts_with(USER_PREFIX)
                && raw != USER_EMPTY_MARKER
                && raw != AGENT_HEADER
                && raw != ASSISTANT_HEADER
        })
        .map(|a| AnchorItem {
            id: a.slug,
            label: a.title,
        })
        .collect()
}

pub(super) fn with_thread_transcript_mut<F>(app: &mut App, thread_id: &str, f: F)
where
    F: FnOnce(&mut String),
{
    if thread_id == app.thread_store.active_thread_id {
        f(&mut app.thread_store.active_transcript_md);
        app.thread_store.thread_transcripts
            .insert(thread_id.to_string(), app.thread_store.active_transcript_md.clone());
    } else {
        let entry = app
            .thread_store.thread_transcripts
            .entry(thread_id.to_string())
            .or_default();
        f(entry);
    }
}

pub(super) fn append_stream_chunk_md(
    app: &mut App,
    thread_id: &str,
    is_first: bool,
    delta: &str,
) {
    if thread_id == app.thread_store.active_thread_id {
        let old_len = app.thread_store.active_transcript_md.len();
        if is_first {
            ensure_paragraph_break(&mut app.thread_store.active_transcript_md);
            app.thread_store
                .active_transcript_md
                .push_str(ASSISTANT_HEADER);
            app.thread_store.active_transcript_md.push('\n');
        }
        app.thread_store.active_transcript_md.push_str(delta);

        let updated_transcript = !is_first
            && app
                .thread_store
                .thread_transcripts
                .get_mut(thread_id)
                .is_some_and(|existing| {
                    if existing.len() == old_len
                        && existing.as_bytes()
                            == &app.thread_store.active_transcript_md.as_bytes()[..old_len]
                    {
                        existing.push_str(delta);
                        true
                    } else {
                        false
                    }
                });
        if !updated_transcript {
            app.thread_store.thread_transcripts.insert(
                thread_id.to_string(),
                app.thread_store.active_transcript_md.clone(),
            );
        }

        let updated_synced = !is_first
            && app
                .thread_store
                .thread_blocks_synced_md
                .get_mut(thread_id)
                .is_some_and(|synced| {
                    if synced.len() == old_len
                        && synced.as_bytes()
                            == &app.thread_store.active_transcript_md.as_bytes()[..old_len]
                    {
                        synced.push_str(delta);
                        true
                    } else {
                        false
                    }
                });
        if !updated_synced {
            app.thread_store.thread_blocks_synced_md.insert(
                thread_id.to_string(),
                app.thread_store.active_transcript_md.clone(),
            );
        }
    } else {
        let should_push_synced = !is_first
            && match (
                app.thread_store.thread_transcripts.get(thread_id),
                app.thread_store.thread_blocks_synced_md.get(thread_id),
            ) {
                (Some(existing), Some(synced)) => existing == synced,
                _ => false,
            };
        if !app.thread_store.thread_transcripts.contains_key(thread_id) {
            app.thread_store
                .thread_transcripts
                .insert(thread_id.to_string(), String::new());
        }
        let entry = app
            .thread_store
            .thread_transcripts
            .get_mut(thread_id)
            .expect("inserted above");
        if is_first {
            ensure_paragraph_break(entry);
            entry.push_str(ASSISTANT_HEADER);
            entry.push('\n');
        }
        entry.push_str(delta);
        if should_push_synced {
            if let Some(synced) = app.thread_store.thread_blocks_synced_md.get_mut(thread_id) {
                synced.push_str(delta);
            }
        } else {
            let cloned = entry.clone();
            app.thread_store
                .thread_blocks_synced_md
                .insert(thread_id.to_string(), cloned);
        }
    }
}

pub fn sync_thread_blocks_md(app: &mut App, thread_id: &str) {
    let md = if thread_id == app.thread_store.active_thread_id {
        app.thread_store.active_transcript_md.clone()
    } else {
        app.thread_store.thread_transcripts
            .get(thread_id)
            .cloned()
            .unwrap_or_default()
    };
    app.thread_store.thread_blocks_synced_md
        .insert(thread_id.to_string(), md);
}

pub(super) fn format_user_display_prompt(prompt: &str, attachment_count: usize) -> String {
    let trimmed = prompt.trim();
    if attachment_count == 0 {
        trimmed.to_string()
    } else {
        let placeholder = format!("[{attachment_count} image attachment(s)]");
        if trimmed.is_empty() || trimmed == placeholder {
            placeholder
        } else {
            format!("{trimmed}\n{placeholder}")
        }
    }
}

pub(super) fn strip_unconfirmed_user_turn_md(
    buf: &mut String,
    raw_prompt: &str,
    display_prompt: &str,
) {
    let candidates = [
        render_node(&AuthorRole::User, display_prompt),
        render_node(&AuthorRole::User, raw_prompt),
    ];
    for candidate in candidates {
        let trimmed_candidate = candidate.trim_end_matches('\n');
        let mut search_end = buf.len();
        while let Some(pos) = buf[..search_end].rfind(trimmed_candidate) {
            let at_line_start = pos == 0 || buf.as_bytes()[pos - 1] == b'\n';
            let after_pos = pos + trimmed_candidate.len();
            let at_line_end =
                after_pos == buf.len() || buf.as_bytes().get(after_pos) == Some(&b'\n');
            if at_line_start && at_line_end {
                let mut remove_end = after_pos;
                while buf.as_bytes().get(remove_end) == Some(&b'\n') {
                    remove_end += 1;
                }
                buf.replace_range(pos..remove_end, "");
                let trimmed_len = buf.trim_end_matches('\n').len();
                buf.truncate(trimmed_len);
                ensure_paragraph_break(buf);
                return;
            }
            if pos == 0 {
                break;
            }
            search_end = pos;
        }
    }
}

pub(super) fn build_blocks_from_turns(
    turns: &[HydratedTurn],
    active_user_node_id: Option<&str>,
) -> ThreadTranscript {
    let mut blocks = ThreadTranscript::new();
    for turn in turns {
        if turn.role.eq_ignore_ascii_case("user") {
            let status = if active_user_node_id.is_some_and(|aid| aid == turn.id) {
                UserTurnStatus::Active
            } else {
                UserTurnStatus::Completed
            };
            blocks.push_user_with_status(&turn.content, Some(turn.id.clone()), status);
        } else if turn.role.eq_ignore_ascii_case("system") {
            if let Some(landmark) = grein_core::DecisionLandmark::parse(&turn.content) {
                blocks.push_join_landmark(
                    landmark.source_topic,
                    landmark.diff_stats,
                    landmark.summary,
                );
                continue;
            }
            blocks.blocks.push(TranscriptBlock::AssistantMarkdown {
                content: turn.content.clone(),
            });
        } else {
            blocks.blocks.push(TranscriptBlock::AssistantMarkdown {
                content: turn.content.clone(),
            });
        }
    }
    blocks
}

pub(super) fn format_tool_result(tool_name: &str, output: &str) -> String {
    let trimmed = output.trim_end_matches(['\r', '\n']);
    if trimmed.trim().is_empty() {
        format!("> ✓ `{tool_name}`\n")
    } else if !trimmed.contains('\n') {
        format!("> ✓ `{tool_name}`: {}\n", trimmed.trim())
    } else {
        format!("> ✓ `{tool_name}`:\n```text\n{trimmed}\n```\n")
    }
}

impl App {
    pub(crate) fn record_agent_commands_note(
        &mut self,
        thread_id: &str,
        commands: &[AgentSlashCommand],
    ) {
        if commands.is_empty() {
            self.interaction.status_notice = Some("No agent commands advertised".to_string());
            return;
        }
        let mut names = Vec::with_capacity(commands.len());
        let mut lines = Vec::with_capacity(commands.len());
        for cmd in commands {
            let cmd_name = if cmd.name.starts_with('/') {
                cmd.name.clone()
            } else {
                format!("/{}", cmd.name)
            };
            names.push(cmd_name.clone());
            if cmd.description.trim().is_empty() {
                lines.push(cmd_name);
            } else {
                lines.push(format!("{cmd_name} — {}", cmd.description.trim()));
            }
        }
        let note = format!("Agent commands:\n{}", lines.join("\n"));
        let md_note = lines
            .iter()
            .map(|l| format!("> ↳ {l}"))
            .collect::<Vec<_>>()
            .join("\n");
        with_thread_transcript_mut(self, thread_id, |buf| {
            ensure_paragraph_break(buf);
            buf.push_str(&md_note);
            buf.push_str("\n\n");
        });
        if thread_id == self.thread_store.active_thread_id {
            self.sync_anchors();
        }
        let resolved_id = if thread_id == "trunk" && self.thread_store.active_thread_id != "trunk" {
            self.thread_store.active_thread_id.clone()
        } else {
            thread_id.to_string()
        };
        self.thread_store.thread_blocks
            .entry(resolved_id.clone())
            .or_default()
            .push_join_note(note);
        sync_thread_blocks_md(self, &resolved_id);
        self.interaction.status_notice = Some(format!("Commands: {}", names.join(", ")));
    }

    fn record_autocomplete_recent_prompt(&mut self, entry: &str) {
        self.composer.autocomplete_recent_prompts.retain(|p| p != entry);
        self.composer.autocomplete_recent_prompts
            .insert(0, entry.to_string());
        if self.composer.autocomplete_recent_prompts.len() > 200 {
            self.composer.autocomplete_recent_prompts.truncate(200);
        }
    }

    pub(crate) fn is_agy_provider_for_thread(&self, thread_id: &str) -> bool {
        let matches_agy = |name: &str| {
            if name.eq_ignore_ascii_case("agy") {
                return true;
            }
            self.ui_prefs.agent_providers.iter().any(|p| {
                (p.id.eq_ignore_ascii_case(name) || p.plugin_id.eq_ignore_ascii_case(name))
                    && p.kind.eq_ignore_ascii_case("agy")
            })
        };
        if let Some(provider) = self
            .thread_store
            .thread_meta
            .get(thread_id)
            .and_then(|m| m.agent_provider.as_deref())
            .filter(|s| !s.is_empty())
        {
            return matches_agy(provider);
        }
        if let Some(def_provider) = self
            .ui_prefs
            .default_agent_provider
            .as_deref()
            .filter(|s| !s.is_empty())
        {
            return matches_agy(def_provider);
        }
        self.ui_prefs
            .agent_providers
            .iter()
            .find(|p| p.is_default)
            .or_else(|| {
                (self.ui_prefs.agent_providers.len() == 1)
                    .then(|| self.ui_prefs.agent_providers.first())
                    .flatten()
            })
            .is_some_and(|p| p.kind.eq_ignore_ascii_case("agy") || p.id.eq_ignore_ascii_case("agy"))
    }

    pub fn submit_composer_prompt(&mut self, prompt: impl Into<String>) {
        self.worktree_panel.worktree_autocomplete_open = false;
        self.worktree_panel.worktree_autocomplete_idx = 0;
        self.composer.composer_completion = None;
        self.composer.composer_completion_dismissed = false;
        self.composer.slash_popup_idx = 0;
        self.composer.slash_popup_dismissed = false;
        self.composer.composer_history.reset_navigation();
        let prompt = prompt.into();
        let trimmed = prompt.trim();
        if let Some(edit) = self
            .composer
            .editing_queued
            .clone()
            .filter(|e| e.thread_id == self.thread_store.active_thread_id)
        {
            if self.daemon_disconnected.is_some() {
                if self.composer.input_buffer.is_empty() {
                    self.composer.input_buffer = prompt;
                    self.composer.cursor_position = self.composer.input_buffer.len();
                }
                self.set_error_notice(
                    "Cannot edit queued prompt while disconnected from background server",
                );
                return;
            }
            if trimmed.is_empty() && edit.attachment_count == 0 {
                self.set_persistent_notice(
                    "Prompt cannot be empty — press Esc to cancel or /:unqueue to remove",
                );
                return;
            }
            self.composer.editing_queued = None;
            let mut prev_content = None;
            let updated = self
                .thread_store
                .thread_queued_turns
                .get_mut(&edit.thread_id)
                .and_then(|items| items.iter_mut().find(|i| i.queue_id == edit.queue_id))
                .map(|item| {
                    prev_content = Some(item.content.clone());
                    item.content = trimmed.to_string();
                })
                .is_some();
            if let Some(orig) = prev_content {
                self.composer
                    .pending_edit_originals
                    .entry((edit.thread_id.clone(), edit.queue_id.clone()))
                    .or_insert(orig);
            }
            if !updated {
                self.composer.input_buffer = prompt;
                self.composer.cursor_position = self.composer.input_buffer.len();
                self.set_persistent_notice("Queued turn already started — kept edits as draft");
                return;
            }
            if !trimmed.is_empty() {
                self.composer.composer_history.record(trimmed);
                self.record_autocomplete_recent_prompt(trimmed);
            }
            self.composer.input_buffer.clear();
            self.composer.cursor_position = 0;
            self.composer.composer_scroll_y = 0;
            if let Some(stashed) = self
                .thread_store
                .thread_drafts
                .remove(&edit.thread_id)
                .filter(|d| !d.is_empty())
            {
                self.composer.input_buffer = stashed;
                self.composer.cursor_position = self.composer.input_buffer.len();
            }
            self.clear_status_notice();
            self.pending_actions.push_back(AppAction::EditQueuedPrompt {
                thread_id: edit.thread_id,
                queue_id: edit.queue_id,
                prompt: trimmed.to_string(),
            });
            return;
        }
        if trimmed.is_empty() && self.composer.pending_attachments.is_empty() {
            return;
        }

        if let Some(rest) = trimmed.strip_prefix('!') {
            let command = rest.trim();
            if !command.is_empty() {
                if self.daemon_disconnected.is_some() {
                    if self.composer.input_buffer.is_empty() {
                        self.composer.input_buffer = prompt;
                        self.composer.cursor_position = self.composer.input_buffer.len();
                    }
                    self.set_error_notice(
                        "Cannot run command while disconnected from background server",
                    );
                    return;
                }
                self.composer.composer_history.record(trimmed);
                let shell_entry = format!("!{command}");
                self.record_autocomplete_recent_prompt(&shell_entry);
                ensure_paragraph_break(&mut self.thread_store.active_transcript_md);
                self.thread_store.active_transcript_md
                    .push_str(&format!("> $ {command}\n\n"));
                self.sync_anchors();
                let active_id = self.thread_store.active_thread_id.clone();
                self.thread_store.thread_blocks
                    .entry(active_id.clone())
                    .or_default()
                    .push_shell_pending(command);
                sync_thread_blocks_md(self, &active_id);
                self.transcript_viewport_mut(&active_id).scroll_to_bottom();
                self.interaction.status_notice = None;
                self.thread_store.thread_active_tool.remove(&active_id);
                self.thread_store.thread_active_tools.remove(&active_id);
                self.thread_store.thread_turn_started_ms
                    .insert(active_id.clone(), now_epoch_ms());
                self.thread_store.thread_statuses
                    .insert(active_id.clone(), "executing".to_string());
                self.pending_actions.push_back(AppAction::RunShell {
                    thread_id: active_id,
                    command: command.to_string(),
                });
            }
            return;
        }

        if let Some(colon_rest) = trimmed.strip_prefix("/:") {
            let rest = colon_rest.trim_start();
            if rest.is_empty() {
                self.interaction.status_notice = Some("Unknown grein command: :".to_string());
                return;
            }
            self.composer.composer_history.record(trimmed);
            let slash_cmd = format!("/{rest}");
            let cmd = App::normalize_slash_alias(&slash_cmd);
            if !self.execute_slash_command(cmd.as_ref(), false)
                && !self.try_execute_provider_palette_command(rest)
            {
                let name = rest.split_whitespace().next().unwrap_or(rest);
                self.interaction.status_notice = Some(format!("Unknown grein command: :{name}"));
            }
            return;
        }

        if trimmed.eq_ignore_ascii_case("/usage") {
            let active_id = self.thread_store.active_thread_id.clone();
            let is_agent = !active_id.is_empty()
                && !self.is_group_thread(&active_id)
                && !self.is_terminal_thread(&active_id);
            let advertised_by_agent = self
                .thread_store
                .thread_commands
                .get(&active_id)
                .is_some_and(|cmds| {
                    cmds.iter()
                        .any(|c| c.name.trim_start_matches('/').eq_ignore_ascii_case("usage"))
                });
            if is_agent && !advertised_by_agent && self.is_agy_provider_for_thread(&active_id) {
                self.composer.composer_history.record(trimmed);
                self.execute_usage_command(false);
                return;
            }
        }

        if self.daemon_disconnected.is_some() {
            if self.composer.input_buffer.is_empty() {
                self.composer.input_buffer = prompt;
                self.composer.cursor_position = self.composer.input_buffer.len();
            }
            self.set_error_notice(
                "Cannot send message while disconnected from background server",
            );
            return;
        }

        let attachments = std::mem::take(&mut self.composer.pending_attachments);
        if !trimmed.is_empty() {
            self.composer.composer_history.record(trimmed);
            self.composer.last_submitted_prompt = Some(trimmed.to_string());
            self.record_autocomplete_recent_prompt(trimmed);
        }

        let pre_sync_id = self.thread_store.active_thread_id.clone();
        let should_queue = self.active_thread_is_busy_or_permission()
            || self.thread_has_queued_or_paused(&pre_sync_id);
        if should_queue {
            let local_queue_id = self.next_local_queue_id();
            self.thread_store
                .thread_queued_turns
                .entry(pre_sync_id.clone())
                .or_default()
                .push(QueuedTurnSummary {
                    queue_id: local_queue_id,
                    content: trimmed.to_string(),
                    attachment_count: attachments.len(),
                    created_at_ms: now_epoch_ms(),
                });
            self.clear_status_notice();
            self.pending_actions.push_back(AppAction::EnqueuePrompt {
                thread_id: pre_sync_id,
                prompt: trimmed.to_string(),
                attachments,
            });
            self.promote_eligible_deferred_permissions();
            return;
        }

        let display_prompt = format_user_display_prompt(trimmed, attachments.len());

        ensure_paragraph_break(&mut self.thread_store.active_transcript_md);
        self.thread_store.active_transcript_md
            .push_str(&render_node(&AuthorRole::User, &display_prompt));
        self.sync_anchors();
        let active_id = self.thread_store.active_thread_id.clone();
        self.thread_store.thread_blocks
            .entry(active_id.clone())
            .or_default()
            .push_user_with_status(&display_prompt, None, UserTurnStatus::Active);
        sync_thread_blocks_md(self, &active_id);
        self.transcript_viewport_mut(&active_id).scroll_to_bottom();
        let slash_tip = trimmed
            .strip_prefix('/')
            .filter(|rest| !rest.starts_with(':') && !rest.starts_with(char::is_whitespace))
            .and_then(|rest| rest.split_whitespace().next())
            .filter(|cmd| !cmd.is_empty())
            .filter(|cmd| {
                !self
                    .thread_store
                    .thread_commands
                    .get(&active_id)
                    .is_some_and(|cmds| {
                        cmds.iter()
                            .any(|c| c.name.trim_start_matches('/').eq_ignore_ascii_case(cmd))
                    })
            })
            .and_then(|cmd| {
                COMMAND_SPECS.iter().find(|s| {
                    s.name.eq_ignore_ascii_case(cmd)
                        || s.aliases.iter().any(|a| a.eq_ignore_ascii_case(cmd))
                })
            })
            .map(|spec| {
                format!(
                    "Sent /{} to agent (tip: use /:{} for Grein's command)",
                    spec.name, spec.name
                )
            });
        if let Some(tip) = slash_tip {
            self.set_typed_notice(StatusNoticeKind::Info, tip, None);
        } else {
            self.clear_status_notice();
        }
        self.thread_store.thread_active_tool.remove(&active_id);
        self.thread_store.thread_active_tools.remove(&active_id);
        self.dopamine.turn_metrics.clear_thread(&active_id);
        let start_ctx = self
            .thread_store.thread_context_usage
            .get(&active_id)
            .map_or(0, |u| u.used_tokens);
        self.dopamine
            .turn_metrics
            .record_turn_start_ctx(&active_id, start_ctx);
        self.thread_store.thread_turn_started_ms
            .insert(active_id.clone(), now_epoch_ms());
        self.thread_store.thread_statuses
            .insert(active_id.clone(), "streaming".to_string());
        if attachments.is_empty() {
            self.pending_actions.push_back(AppAction::SendPrompt {
                thread_id: active_id,
                prompt: trimmed.to_string(),
            });
        } else {
            self.pending_actions
                .push_back(AppAction::SendPromptWithAttachments {
                    thread_id: active_id,
                    prompt: trimmed.to_string(),
                    attachments,
                });
        }
        self.promote_eligible_deferred_permissions();
    }

    pub fn submit_steer_prompt(&mut self, prompt: impl Into<String>) {
        self.worktree_panel.worktree_autocomplete_open = false;
        self.worktree_panel.worktree_autocomplete_idx = 0;
        self.composer.composer_completion = None;
        self.composer.composer_completion_dismissed = false;
        self.composer.slash_popup_idx = 0;
        self.composer.slash_popup_dismissed = false;
        self.composer.composer_history.reset_navigation();
        let prompt = prompt.into();
        let trimmed = prompt.trim();
        let active_id = self.thread_store.active_thread_id.clone();

        if trimmed.is_empty() && self.composer.pending_attachments.is_empty() {
            if self.thread_store.thread_queue_paused.contains(&active_id) {
                self.resume_turn_queue_for(&active_id);
            } else if self.is_thread_busy(&active_id) {
                self.set_persistent_notice(
                    "Type a message to steer, or press Esc / Ctrl+C to cancel",
                );
            } else if self.is_thread_busy_or_permission(&active_id) {
                self.set_persistent_notice("Type a message to steer");
            }
            return;
        }
        if self.daemon_disconnected.is_some() {
            if self.composer.input_buffer.is_empty() {
                self.composer.input_buffer = prompt;
                self.composer.cursor_position = self.composer.input_buffer.len();
            }
            self.set_error_notice(
                "Cannot steer while disconnected from background server",
            );
            return;
        }
        if self
            .composer
            .editing_queued
            .as_ref()
            .is_some_and(|e| e.thread_id == active_id)
        {
            self.composer.editing_queued = None;
        }
        let attachments = std::mem::take(&mut self.composer.pending_attachments);
        if !trimmed.is_empty() {
            self.composer.composer_history.record(trimmed);
            self.composer.last_submitted_prompt = Some(trimmed.to_string());
            self.record_autocomplete_recent_prompt(trimmed);
        }
        self.set_positive_toast("Steering active turn...");
        self.pending_actions.push_back(AppAction::SteerPrompt {
            thread_id: active_id,
            prompt: trimmed.to_string(),
            attachments,
        });
        self.promote_eligible_deferred_permissions();
    }

    pub fn apply_agent_response(&mut self, response: &str) {
        let clean = response.trim_end_matches('\n');
        let has_open_agent_turn = has_open_agent_turn(&self.thread_store.active_transcript_md);
        if has_open_agent_turn {
            let trimmed_len = self.thread_store.active_transcript_md.trim_end_matches('\n').len();
            self.thread_store.active_transcript_md.truncate(trimmed_len);
            self.thread_store.active_transcript_md.push('\n');
            self.thread_store.active_transcript_md.push_str(clean);
            self.thread_store.active_transcript_md.push_str("\n\n");
        } else {
            ensure_paragraph_break(&mut self.thread_store.active_transcript_md);
            self.thread_store.active_transcript_md
                .push_str(&render_node(&AuthorRole::Assistant, clean));
        }
        self.sync_anchors();
        let active_id = self.thread_store.active_thread_id.clone();
        let blocks = self.thread_store.thread_blocks.entry(active_id.clone()).or_default();
        if has_open_agent_turn {
            if let Some(TranscriptBlock::AssistantMarkdown { content }) = blocks.blocks.last_mut() {
                if !content.is_empty() && !clean.is_empty() {
                    content.push('\n');
                }
                content.push_str(clean);
            } else {
                blocks.append_assistant_chunk(clean);
            }
        } else {
            blocks.append_assistant_chunk(clean);
        }
        sync_thread_blocks_md(self, &active_id);
    }

    pub fn sync_anchors(&mut self) {
        let turns = collect_turns(&self.thread_store.active_transcript_md);
        if self.thread_store.threads.is_empty() && !turns.is_empty() {
            let title = turns
                .iter()
                .find(|(role, _)| *role == AuthorRole::User)
                .map(|(_, content)| {
                    content
                        .lines()
                        .next()
                        .unwrap_or("Active Session")
                        .to_string()
                })
                .unwrap_or_else(|| "Active Session".to_string());
            let old_id = self.thread_store.active_thread_id.clone();
            let new_id = if self.thread_store.active_thread_id.is_empty() || self.thread_store.active_thread_id == "trunk" {
                let id = ThreadId::now_v7().to_string();
                self.thread_store.active_thread_id = id.clone();
                id
            } else {
                self.thread_store.active_thread_id.clone()
            };
            if old_id != new_id {
                if let Some(prev_blocks) = self.thread_store.thread_blocks.remove(&old_id) {
                    self.thread_store.thread_blocks.insert(new_id.clone(), prev_blocks);
                }
                if let Some(prev_synced) = self.thread_store.thread_blocks_synced_md.remove(&old_id) {
                    self.thread_store.thread_blocks_synced_md
                        .insert(new_id.clone(), prev_synced);
                }
                if let Some(prev_vp) = self.thread_store.thread_viewports.remove(&old_id) {
                    self.thread_store.thread_viewports.insert(new_id.clone(), prev_vp);
                }
                self.thread_store.thread_transcripts.remove(&old_id);
            }
            self.thread_store.push_thread(ThreadItem {
                id: new_id,
                title,
                custom_name: None,
                anchors: Vec::new(),
            });
        }

        self.thread_store.thread_transcripts.insert(
            self.thread_store.active_thread_id.clone(),
            self.thread_store.active_transcript_md.clone(),
        );

        let anchor_items = parse_anchors_for_transcript(&self.thread_store.active_transcript_md);
        if let Some(thread) = self
            .thread_store.threads
            .iter_mut()
            .find(|t| t.id == self.thread_store.active_thread_id)
        {
            thread.anchors = anchor_items;
        } else if let Some(thread) = self.thread_store.threads.first_mut() {
            thread.anchors = anchor_items;
        }

        rebuild_tree_nodes(self);
    }
}
