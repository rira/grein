use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use grein_core::port::dto::{
    EngineStreamEvent, SubagentStatus, SubagentTranscriptEntry, SubagentTranscriptEntryKind,
};
use serde_json::Value;

use super::claude_observer::{
    encode_claude_project_dir, ClaudeObserverState, ClaudeSubagentEntry, DiscoveredAgentDelta,
    MAX_CLAUDE_PROJECT_DIRS, STALE_FILE_GRACE,
};
use super::parser::read_complete_lines_from;
use super::retention::{
    is_terminal_expired, now_epoch_ms, retention_sort_key, MAX_LAYER1_ENTRY_CHARS,
    MAX_LAYER1_TRANSCRIPT_ENTRIES, MAX_SUBAGENTS_PER_THREAD,
};
use super::shorten_model_name;
use super::transcript::{
    cap_entry_detail_chars, format_tool_args_detail, parse_timestamp_ms, truncate_detail_preview,
};

pub(super) struct ParsedClaudeRecords {
    pub(super) entries: Vec<SubagentTranscriptEntry>,
    pub(super) first_prompt: Option<String>,
    pub(super) session_id: Option<String>,
    pub(super) model: Option<String>,
    pub(super) latest_activity: Option<String>,
    pub(super) tool_names: HashMap<String, String>,
    pub(super) terminal_status: Option<(SubagentStatus, String)>,
    pub(super) last_assistant_final_text: bool,
    pub(super) has_pending_tool_use: bool,
}

pub(super) fn remove_claude_entry_locked(
    guard: &mut ClaudeObserverState,
    key: &str,
) -> Option<ClaudeSubagentEntry> {
    let entry = guard.entries.remove(key)?;
    if let Some(ref aid) = entry.linked_agent_id {
        guard
            .agent_to_subagent
            .retain(|(_, id), v| !(id == aid && v == key));
    }
    if let Some(ref path) = entry.linked_path {
        guard.file_cursors.remove(path);
        guard.retired_paths.insert(path.clone());
    }
    Some(entry)
}

pub(super) fn enforce_claude_retention_locked(
    guard: &mut ClaudeObserverState,
    thread_id: &str,
) -> Vec<(String, String)> {
    let mut ranked: Vec<(String, _)> = guard
        .entries
        .iter()
        .filter(|(_, e)| e.thread_id == thread_id)
        .map(|(k, e)| {
            (
                k.clone(),
                retention_sort_key(
                    e.snapshot.status,
                    e.snapshot.started_at_ms,
                    e.completed_at_ms,
                    e.order_seq,
                ),
            )
        })
        .collect();
    if ranked.len() <= MAX_SUBAGENTS_PER_THREAD {
        return Vec::new();
    }
    ranked.sort_by_key(|(_, r)| *r);
    let mut evicted = Vec::new();
    for (key, _) in ranked.into_iter().skip(MAX_SUBAGENTS_PER_THREAD) {
        if let Some(entry) = remove_claude_entry_locked(guard, &key) {
            evicted.push((entry.thread_id, entry.snapshot.id));
        }
    }
    evicted
}

pub(super) fn prune_claude_terminal_locked(
    guard: &mut ClaudeObserverState,
    thread_id: &str,
) -> Vec<String> {
    let keys: Vec<String> = guard
        .entries
        .iter()
        .filter(|(_, e)| e.thread_id == thread_id && e.snapshot.status != SubagentStatus::Running)
        .map(|(k, _)| k.clone())
        .collect();
    let mut removed = Vec::with_capacity(keys.len());
    for key in keys {
        if let Some(entry) = remove_claude_entry_locked(guard, &key) {
            removed.push(entry.snapshot.id);
        }
    }
    removed
}

pub(super) fn evict_claude_expired_locked(
    guard: &mut ClaudeObserverState,
    done_ttl: Duration,
    stale_ttl: Duration,
) -> Vec<(String, String)> {
    let now_ms = now_epoch_ms();
    let keys: Vec<String> = guard
        .entries
        .iter()
        .filter(|(_, e)| {
            is_terminal_expired(
                &e.snapshot,
                e.completed_at_ms,
                now_ms,
                done_ttl,
                stale_ttl,
            )
        })
        .map(|(k, _)| k.clone())
        .collect();
    let mut removed = Vec::with_capacity(keys.len());
    for key in keys {
        if let Some(entry) = remove_claude_entry_locked(guard, &key) {
            removed.push((entry.thread_id, entry.snapshot.id));
        }
    }
    removed
}

pub(super) fn dismiss_claude_subagent_locked(
    guard: &mut ClaudeObserverState,
    key: &str,
) -> bool {
    let Some(entry) = guard.entries.get(key) else {
        return false;
    };
    if entry.snapshot.status == SubagentStatus::Running {
        return false;
    }
    remove_claude_entry_locked(guard, key).is_some()
}

pub(super) fn collect_claude_deltas(
    projects_root: &Path,
    created_at: SystemTime,
    targets: Vec<(String, String, Option<String>)>,
    file_offsets: &HashMap<PathBuf, u64>,
    linked_paths: &HashSet<PathBuf>,
    retired_paths: &HashSet<PathBuf>,
) -> Vec<DiscoveredAgentDelta> {
    let cutoff = created_at
        .checked_sub(STALE_FILE_GRACE)
        .unwrap_or(SystemTime::UNIX_EPOCH);
    let mut discovered_deltas = Vec::new();
    let mut seen_paths = HashSet::new();

    for (thread_id, session_id, cwd_opt) in targets {
        let subagents_dirs =
            locate_session_subagents_dirs(projects_root, &session_id, cwd_opt.as_deref());
        for dir in subagents_dirs {
            let Ok(read_dir) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in read_dir.flatten() {
                let path = entry.path();
                if retired_paths.contains(&path) || !seen_paths.insert(path.clone()) {
                    continue;
                }
                let Some(agent_id) = extract_agent_id_from_path(&path) else {
                    continue;
                };
                let Ok(meta) = fs::metadata(&path) else {
                    continue;
                };
                if !meta.is_file() {
                    continue;
                }
                let modified_at = meta.modified().ok();
                if !linked_paths.contains(&path) && modified_at.is_some_and(|mt| mt < cutoff) {
                    continue;
                }
                let prev_offset = file_offsets.get(&path).copied().unwrap_or(0);
                let (new_offset, lines) = read_complete_lines_from(&path, prev_offset);
                if lines.is_empty() && new_offset == prev_offset {
                    continue;
                }
                discovered_deltas.push(DiscoveredAgentDelta {
                    thread_id: thread_id.clone(),
                    session_id: session_id.clone(),
                    agent_id,
                    path,
                    new_offset,
                    lines,
                    modified_at,
                });
            }
        }
    }
    discovered_deltas
}

pub(super) fn locate_session_subagents_dirs(
    projects_root: &Path,
    session_id: &str,
    cwd: Option<&str>,
) -> Vec<PathBuf> {
    if let Some(dir) = cwd.map(str::trim).filter(|s| !s.is_empty()) {
        let candidate = projects_root
            .join(encode_claude_project_dir(dir))
            .join(session_id)
            .join("subagents");
        if candidate.is_dir() {
            return vec![candidate];
        }
    }
    let Ok(entries) = fs::read_dir(projects_root) else {
        return Vec::new();
    };
    let mut dirs = Vec::new();
    for (idx, entry) in entries.flatten().enumerate() {
        if idx >= MAX_CLAUDE_PROJECT_DIRS {
            break;
        }
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let candidate = path.join(session_id).join("subagents");
        if candidate.is_dir() {
            dirs.push(candidate);
        }
    }
    dirs
}

pub(super) fn extract_agent_id_from_path(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    let stem = name.strip_prefix("agent-")?.strip_suffix(".jsonl")?;
    let trimmed = stem.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

pub(super) fn apply_claude_delta(
    guard: &mut ClaudeObserverState,
    delta: DiscoveredAgentDelta,
    events_to_emit: &mut Vec<EngineStreamEvent>,
) {
    if guard.retired_paths.contains(&delta.path) {
        return;
    }
    let existing_entry = guard
        .agent_to_subagent
        .get(&(delta.session_id.clone(), delta.agent_id.clone()))
        .and_then(|k| guard.entries.get(k));
    let existing_tool_names = existing_entry
        .map(|e| e.tool_names.clone())
        .unwrap_or_default();
    let initial_final_text = existing_entry.is_some_and(|e| e.last_assistant_final_text);
    let initial_pending_tool_use = existing_entry.is_some_and(|e| e.has_pending_tool_use);

    let parsed = parse_claude_lines(
        &delta.lines,
        existing_tool_names,
        initial_final_text,
        initial_pending_tool_use,
    );
    let file_session = parsed.session_id.as_deref().or_else(|| {
        guard
            .file_cursors
            .get(&delta.path)
            .and_then(|c| c.session_id.as_deref())
    });
    if let Some(fsid) = file_session {
        if fsid != delta.session_id {
            return;
        }
    }

    let cursor_prompt = parsed.first_prompt.clone().or_else(|| {
        guard
            .file_cursors
            .get(&delta.path)
            .and_then(|c| c.first_prompt.clone())
    });

    let mut is_initial_link = false;
    let sub_key = if let Some(existing_key) = guard
        .agent_to_subagent
        .get(&(delta.session_id.clone(), delta.agent_id.clone()))
        .cloned()
    {
        existing_key
    } else if let Some(matched_key) = find_matching_claude_subagent(
        &guard.entries,
        &delta.thread_id,
        &delta.agent_id,
        cursor_prompt.as_deref(),
        delta.modified_at,
    ) {
        guard.agent_to_subagent.insert(
            (delta.session_id.clone(), delta.agent_id.clone()),
            matched_key.clone(),
        );
        if let Some(entry) = guard.entries.get_mut(&matched_key) {
            entry.linked_agent_id = Some(delta.agent_id.clone());
            entry.linked_path = Some(delta.path.clone());
        }
        is_initial_link = true;
        matched_key
    } else {
        return;
    };

    let has_parsed_prompt = parsed.first_prompt.is_some();
    let cursor = guard.file_cursors.entry(delta.path).or_default();
    if delta.new_offset > cursor.offset {
        cursor.offset = delta.new_offset;
    }
    if cursor.first_prompt.is_none() {
        cursor.first_prompt = parsed.first_prompt;
    }
    if cursor.session_id.is_none() {
        cursor.session_id = parsed.session_id;
    }

    let next_gen = guard.next_gen;
    let Some(entry) = guard.entries.get_mut(&sub_key) else {
        return;
    };
    entry.tool_names = parsed.tool_names;
    entry.last_assistant_final_text = parsed.last_assistant_final_text;
    entry.has_pending_tool_use = parsed.has_pending_tool_use;
    entry.last_activity_at = SystemTime::now();

    let mut snap_changed = false;
    let mut transitioned_terminal = false;
    if let Some(model) = parsed.model {
        if entry.snapshot.model.as_deref() != Some(&model) {
            entry.snapshot.model = Some(model);
            snap_changed = true;
        }
    }
    if entry.snapshot.status == SubagentStatus::Running {
        if let Some((term_status, term_act)) = parsed.terminal_status {
            let completed_ms = now_epoch_ms();
            entry.snapshot.status = term_status;
            entry.snapshot.activity = Some(term_act);
            entry.completed_at_ms = Some(completed_ms);
            entry.snapshot.completed_at_ms = Some(completed_ms);
            entry.order_seq = next_gen;
            entry.final_polled = true;
            snap_changed = true;
            transitioned_terminal = true;
        } else if let Some(act) = parsed.latest_activity {
            if entry.snapshot.activity.as_deref() != Some(&act) {
                entry.snapshot.activity = Some(act);
                snap_changed = true;
            }
        }
    }
    let tid = entry.thread_id.clone();
    if snap_changed {
        events_to_emit.push(EngineStreamEvent::SubagentUpdated {
            thread_id: tid.clone(),
            subagent: entry.snapshot.clone(),
        });
    }

    if !parsed.entries.is_empty() || is_initial_link {
        let mut incoming = parsed.entries;
        if is_initial_link && entry.entries.is_empty() {
            if let Some(prompt_text) = entry
                .prompt
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let has_prompt = has_parsed_prompt
                    || incoming.iter().any(|e| {
                        e.kind == SubagentTranscriptEntryKind::Status && e.title == "Prompt"
                    });
                if !has_prompt {
                    incoming.insert(
                        0,
                        SubagentTranscriptEntry {
                            kind: SubagentTranscriptEntryKind::Status,
                            title: "Prompt".to_string(),
                            detail: Some(cap_entry_detail_chars(
                                prompt_text,
                                MAX_LAYER1_ENTRY_CHARS,
                            )),
                            timestamp_ms: Some(entry.snapshot.started_at_ms),
                        },
                    );
                }
            }
        }

        let mut delta_out = Vec::new();
        let mut replaced = is_initial_link;
        let mut mutated = false;
        if is_initial_link {
            entry.entries.clear();
            entry.truncated = false;
        }

        for item in incoming {
            match apply_entry_or_coalesce(&mut entry.entries, &item) {
                DeltaOutcome::DuplicateSkipped => continue,
                DeltaOutcome::Coalesced => {
                    mutated = true;
                    if !is_initial_link {
                        replaced = true;
                    }
                }
                DeltaOutcome::Appended => {
                    entry.entries.push(item.clone());
                    delta_out.push(item);
                    mutated = true;
                }
            }
        }

        if entry.entries.len() > MAX_LAYER1_TRANSCRIPT_ENTRIES {
            let drop_count = entry.entries.len() - MAX_LAYER1_TRANSCRIPT_ENTRIES;
            entry.entries.drain(..drop_count);
            entry.truncated = true;
            replaced = true;
            mutated = true;
        }

        if (mutated || is_initial_link) && !entry.entries.is_empty() {
            entry.has_rich_log = true;
            entry.transcript_seq += 1;
            let emit_entries = if replaced {
                entry.entries.clone()
            } else {
                delta_out
            };
            if !emit_entries.is_empty() || is_initial_link {
                events_to_emit.push(EngineStreamEvent::SubagentTranscriptUpdated {
                    thread_id: entry.thread_id.clone(),
                    subagent_id: entry.snapshot.id.clone(),
                    seq: entry.transcript_seq,
                    entries: emit_entries,
                    replace: replaced,
                    has_rich_log: entry.has_rich_log,
                });
            }
        }
    }
    if transitioned_terminal {
        guard.next_gen = next_gen + 1;
        for (etid, esid) in enforce_claude_retention_locked(guard, &tid) {
            events_to_emit.push(EngineStreamEvent::SubagentRemoved {
                thread_id: etid,
                subagent_id: esid,
            });
        }
    }
}

enum DeltaOutcome {
    Appended,
    Coalesced,
    DuplicateSkipped,
}

fn apply_entry_or_coalesce(
    existing: &mut [SubagentTranscriptEntry],
    item: &SubagentTranscriptEntry,
) -> DeltaOutcome {
    let Some(last) = existing.last_mut() else {
        return DeltaOutcome::Appended;
    };
    if item.kind == SubagentTranscriptEntryKind::Status
        && last.kind == item.kind
        && last.title == item.title
        && last.detail == item.detail
    {
        return DeltaOutcome::DuplicateSkipped;
    }
    if matches!(
        item.kind,
        SubagentTranscriptEntryKind::Message | SubagentTranscriptEntryKind::Thought
    ) && last.kind == item.kind
        && last.title == item.title
    {
        if let Some(new_text) = item.detail.as_deref() {
            let cur_chars = last.detail.as_deref().map_or(0, |d| d.chars().count());
            if cur_chars >= MAX_LAYER1_ENTRY_CHARS {
                return DeltaOutcome::Appended;
            }
            let needs_sep = last
                .detail
                .as_deref()
                .is_some_and(|d| !d.is_empty() && !d.ends_with('\n') && !new_text.starts_with('\n'));
            let added_chars = usize::from(needs_sep) + new_text.chars().count();
            if cur_chars.saturating_add(added_chars) > MAX_LAYER1_ENTRY_CHARS {
                return DeltaOutcome::Appended;
            }
            let buf = last.detail.get_or_insert_with(String::new);
            if needs_sep {
                buf.push('\n');
            }
            buf.push_str(new_text);
            if item.timestamp_ms.is_some() {
                last.timestamp_ms = item.timestamp_ms;
            }
            return DeltaOutcome::Coalesced;
        }
    }
    DeltaOutcome::Appended
}

fn normalize_prompt_cmp(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn file_not_before_subagent(modified_at: Option<SystemTime>, started_at_ms: u64) -> bool {
    let Some(mt) = modified_at else {
        return true;
    };
    let mt_ms = mt
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    mt_ms.saturating_add(2_000) >= started_at_ms
}

fn find_matching_claude_subagent(
    entries: &HashMap<String, ClaudeSubagentEntry>,
    thread_id: &str,
    agent_id: &str,
    first_prompt: Option<&str>,
    modified_at: Option<SystemTime>,
) -> Option<String> {
    let mut candidates: Vec<(&String, &ClaudeSubagentEntry)> = entries
        .iter()
        .filter(|(_, e)| e.thread_id == thread_id && e.linked_agent_id.is_none())
        .collect();
    candidates.sort_by_key(|(_, e)| e.generation);
    if candidates.is_empty() {
        return None;
    }

    if let Some((k, _)) = candidates
        .iter()
        .find(|(_, e)| e.hint_agent_id.as_deref() == Some(agent_id))
    {
        return Some((*k).clone());
    }

    let eligible: Vec<(&String, &ClaudeSubagentEntry)> = candidates
        .iter()
        .copied()
        .filter(|(_, e)| {
            e.hint_agent_id
                .as_deref()
                .is_none_or(|h| h == agent_id)
                && file_not_before_subagent(modified_at, e.snapshot.started_at_ms)
        })
        .collect();

    let norm_fp = first_prompt
        .map(normalize_prompt_cmp)
        .filter(|s| !s.is_empty());

    if let Some(fp) = norm_fp.as_deref() {
        if let Some((k, _)) = eligible.iter().find(|(_, e)| {
            e.prompt
                .as_deref()
                .map(normalize_prompt_cmp)
                .is_some_and(|p| {
                    !p.is_empty() && (p == fp || p.starts_with(fp) || fp.starts_with(&p))
                })
        }) {
            return Some((*k).clone());
        }
    } else if candidates.len() > 1
        || candidates
            .iter()
            .any(|(_, e)| e.prompt.as_deref().is_some_and(|p| !p.trim().is_empty()))
    {
        return None;
    }

    let fallback: Vec<(&String, &ClaudeSubagentEntry)> = eligible
        .into_iter()
        .filter(|(_, e)| {
            norm_fp.is_none()
                || e.prompt
                    .as_deref()
                    .map(normalize_prompt_cmp)
                    .is_none_or(|p| p.is_empty())
        })
        .collect();

    if let Some((k, _)) = fallback
        .iter()
        .find(|(_, e)| e.snapshot.status == SubagentStatus::Running)
    {
        return Some((*k).clone());
    }

    fallback.into_iter().next_back().map(|(k, _)| k.clone())
}

pub(super) fn parse_claude_lines(
    lines: &[String],
    mut tool_names: HashMap<String, String>,
    initial_final_text: bool,
    initial_pending_tool_use: bool,
) -> ParsedClaudeRecords {
    let mut out = ParsedClaudeRecords {
        entries: Vec::new(),
        first_prompt: None,
        session_id: None,
        model: None,
        latest_activity: None,
        tool_names: HashMap::new(),
        terminal_status: None,
        last_assistant_final_text: initial_final_text,
        has_pending_tool_use: initial_pending_tool_use,
    };

    for line in lines {
        let Ok(val) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if out.session_id.is_none() {
            out.session_id = val
                .get("sessionId")
                .or_else(|| val.get("session_id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
        }
        let ts = parse_timestamp_ms(&val);
        let ty = val.get("type").and_then(Value::as_str).unwrap_or("");
        let is_meta = val.get("isMeta").and_then(Value::as_bool).unwrap_or(false);
        let is_api_err = val
            .get("isApiErrorMessage")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        if is_api_err || ty.eq_ignore_ascii_case("error") {
            let msg = val
                .get("error")
                .or_else(|| val.get("message").and_then(|m| m.get("content")))
                .and_then(extract_text_from_value)
                .and_then(|s| truncate_detail_preview(&s));
            out.entries.push(SubagentTranscriptEntry {
                kind: SubagentTranscriptEntryKind::Error,
                title: "Error".to_string(),
                detail: msg,
                timestamp_ms: ts,
            });
            out.last_assistant_final_text = false;
            out.terminal_status = None;
            continue;
        }

        if ty.eq_ignore_ascii_case("result") {
            let is_err = val.get("is_error").and_then(Value::as_bool) == Some(true);
            out.terminal_status = Some(if is_err {
                (SubagentStatus::Failed, "error".to_string())
            } else {
                (SubagentStatus::Completed, "done".to_string())
            });
            out.last_assistant_final_text = false;
            out.has_pending_tool_use = false;
            continue;
        }

        let msg_obj = val.get("message").unwrap_or(&val);
        if let Some(raw_model) = msg_obj.get("model").and_then(Value::as_str) {
            let short = shorten_model_name(raw_model);
            if !short.is_empty() {
                out.model = Some(short);
            }
        }
        let content = msg_obj.get("content").or_else(|| val.get("content"));

        if ty.eq_ignore_ascii_case("user") && !is_meta {
            out.terminal_status = None;
            out.last_assistant_final_text = false;
            out.has_pending_tool_use = false;
            match content {
                Some(Value::String(s)) => {
                    let trimmed = s.trim();
                    if !trimmed.is_empty() {
                        if out.first_prompt.is_none() {
                            out.first_prompt = Some(trimmed.to_string());
                        }
                        out.entries.push(SubagentTranscriptEntry {
                            kind: SubagentTranscriptEntryKind::Status,
                            title: "Prompt".to_string(),
                            detail: Some(cap_entry_detail_chars(trimmed, MAX_LAYER1_ENTRY_CHARS)),
                            timestamp_ms: ts,
                        });
                    }
                }
                Some(Value::Array(blocks)) => {
                    for block in blocks {
                        parse_claude_content_block(block, true, ts, &mut tool_names, &mut out);
                    }
                }
                _ => {}
            }
            continue;
        }

        if ty.eq_ignore_ascii_case("assistant")
            || msg_obj.get("role").and_then(Value::as_str) == Some("assistant")
        {
            let stop_reason = msg_obj
                .get("stop_reason")
                .or_else(|| val.get("stop_reason"))
                .and_then(Value::as_str);
            let mut has_tool_use = false;
            let mut has_text = false;
            match content {
                Some(Value::String(s)) => {
                    if let Some(detail) = truncate_detail_preview(s) {
                        has_text = true;
                        out.entries.push(SubagentTranscriptEntry {
                            kind: SubagentTranscriptEntryKind::Message,
                            title: "Message".to_string(),
                            detail: Some(detail),
                            timestamp_ms: ts,
                        });
                    }
                }
                Some(Value::Array(blocks)) => {
                    for block in blocks {
                        let btype = block.get("type").and_then(Value::as_str).unwrap_or("");
                        if btype == "tool_use" {
                            has_tool_use = true;
                        } else if btype == "text"
                            && block
                                .get("text")
                                .and_then(Value::as_str)
                                .is_some_and(|t| !t.trim().is_empty())
                        {
                            has_text = true;
                        }
                        parse_claude_content_block(block, false, ts, &mut tool_names, &mut out);
                    }
                }
                _ => {}
            }
            if has_tool_use || stop_reason == Some("tool_use") {
                out.terminal_status = None;
                out.last_assistant_final_text = false;
                out.has_pending_tool_use = true;
            } else if matches!(
                stop_reason,
                Some("end_turn" | "stop_sequence" | "max_tokens")
            ) {
                out.terminal_status = Some((SubagentStatus::Completed, "done".to_string()));
                out.last_assistant_final_text = true;
                out.has_pending_tool_use = false;
            } else if has_text {
                out.last_assistant_final_text = true;
                out.has_pending_tool_use = false;
            } else {
                out.last_assistant_final_text = false;
                out.has_pending_tool_use = false;
            }
        }
    }

    out.tool_names = tool_names;
    out
}

fn parse_claude_content_block(
    block: &Value,
    is_user: bool,
    ts: Option<u64>,
    tool_names: &mut HashMap<String, String>,
    out: &mut ParsedClaudeRecords,
) {
    let btype = block.get("type").and_then(Value::as_str).unwrap_or("");
    match btype {
        "thinking" => {
            if let Some(thinking) = block.get("thinking").and_then(Value::as_str) {
                if let Some(detail) = truncate_detail_preview(thinking) {
                    out.entries.push(SubagentTranscriptEntry {
                        kind: SubagentTranscriptEntryKind::Thought,
                        title: "Thought".to_string(),
                        detail: Some(detail),
                        timestamp_ms: ts,
                    });
                }
            }
        }
        "text" => {
            if let Some(text) = block.get("text").and_then(Value::as_str) {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    if is_user {
                        if out.first_prompt.is_none() {
                            out.first_prompt = Some(trimmed.to_string());
                        }
                        out.entries.push(SubagentTranscriptEntry {
                            kind: SubagentTranscriptEntryKind::Status,
                            title: "Prompt".to_string(),
                            detail: Some(cap_entry_detail_chars(trimmed, MAX_LAYER1_ENTRY_CHARS)),
                            timestamp_ms: ts,
                        });
                    } else {
                        out.entries.push(SubagentTranscriptEntry {
                            kind: SubagentTranscriptEntryKind::Message,
                            title: "Message".to_string(),
                            detail: Some(cap_entry_detail_chars(trimmed, MAX_LAYER1_ENTRY_CHARS)),
                            timestamp_ms: ts,
                        });
                    }
                }
            }
        }
        "tool_use" => {
            const MAX_TRACKED_TOOL_NAMES: usize = 256;
            let name = block
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("tool");
            if let Some(id) = block.get("id").and_then(Value::as_str) {
                if !tool_names.contains_key(id) && tool_names.len() >= MAX_TRACKED_TOOL_NAMES {
                    if let Some(evict_id) = tool_names.keys().next().cloned() {
                        tool_names.remove(&evict_id);
                    }
                }
                tool_names.insert(id.to_string(), name.to_string());
            }
            let detail = format_tool_args_detail(block.get("input"));
            out.latest_activity = Some(name.to_string());
            out.entries.push(SubagentTranscriptEntry {
                kind: SubagentTranscriptEntryKind::ToolCall,
                title: name.to_string(),
                detail,
                timestamp_ms: ts,
            });
        }
        "tool_result" => {
            let is_err = block
                .get("is_error")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let tool_name = block
                .get("tool_use_id")
                .and_then(Value::as_str)
                .and_then(|id| tool_names.remove(id));
            let content_text = block
                .get("content")
                .and_then(extract_text_from_value)
                .and_then(|s| truncate_detail_preview(&s));
            if is_err {
                let title = match tool_name {
                    Some(n) => format!("{n} failed"),
                    None => "Tool Error".to_string(),
                };
                out.entries.push(SubagentTranscriptEntry {
                    kind: SubagentTranscriptEntryKind::Error,
                    title,
                    detail: content_text,
                    timestamp_ms: ts,
                });
            } else if let Some(detail) = content_text {
                let title = match tool_name {
                    Some(n) => format!("{n} result"),
                    None => "Tool result".to_string(),
                };
                out.entries.push(SubagentTranscriptEntry {
                    kind: SubagentTranscriptEntryKind::ToolCall,
                    title,
                    detail: Some(detail),
                    timestamp_ms: ts,
                });
            }
        }
        _ => {}
    }
}

fn extract_text_from_value(val: &Value) -> Option<String> {
    match val {
        Value::String(s) => Some(s.clone()),
        Value::Array(items) => {
            let parts: Vec<String> = items
                .iter()
                .filter_map(|item| {
                    item.get("text")
                        .and_then(Value::as_str)
                        .or_else(|| item.as_str())
                        .map(str::to_string)
                })
                .collect();
            (!parts.is_empty()).then(|| parts.join("\n"))
        }
        _ => None,
    }
}

pub(super) fn extract_claude_agent_id_hint(output: &str) -> Option<String> {
    for marker in ["agentId:", "\"agentId\":", "\"agent_id\":", "agent_id:"] {
        if let Some(pos) = output.find(marker) {
            let rest = output[pos + marker.len()..].trim_start();
            let rest = rest.trim_start_matches(['"', '\'', ' ']);
            let id: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .collect();
            if !id.is_empty()
                && !id.eq_ignore_ascii_case("null")
                && !id.eq_ignore_ascii_case("undefined")
            {
                return Some(id);
            }
        }
    }
    None
}
