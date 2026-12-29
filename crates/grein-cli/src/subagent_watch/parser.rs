use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use grein_core::port::dto::SubagentStatus;
use serde_json::Value;

use super::TrackedEntry;

pub(super) const MAX_TRANSCRIPT_READ_BYTES: usize = 2 * 1024 * 1024;
const MAX_FULL_TRANSCRIPT_BYTES: u64 = 16 * 1024 * 1024;
pub(super) const MAX_BRAIN_DIR_ENTRIES: usize = 512;

pub(super) struct ParentTranscriptDelta {
    pub(super) conv_id: String,
    pub(super) path: PathBuf,
    pub(super) new_offset: u64,
    pub(super) correlation: TranscriptCorrelation,
    pub(super) invocations: Vec<(Option<String>, Option<String>)>,
    pub(super) discoveries: Vec<(DiscoveredSubagent, bool)>,
    pub(super) senders: Vec<String>,
}

pub(super) struct ChildTranscriptDelta {
    pub(super) sub_key: String,
    pub(super) child_path: PathBuf,
    pub(super) new_offset: u64,
    pub(super) lines: Vec<String>,
}

pub(super) fn scan_brain_dir_candidates(
    brain_root: &Path,
    cutoff: SystemTime,
    max_entries: usize,
) -> Vec<(String, PathBuf)> {
    let Ok(dir_entries) = fs::read_dir(brain_root) else {
        return Vec::new();
    };
    let max_inspected = max_entries.saturating_mul(8).max(max_entries);
    let mut candidates = Vec::new();
    for (inspected, entry) in dir_entries.flatten().enumerate() {
        if inspected >= max_inspected || candidates.len() >= max_entries {
            break;
        }
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(conv_id) = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_string)
        else {
            continue;
        };
        let Some(t_path) = child_transcript_path(brain_root, &conv_id) else {
            continue;
        };
        let Ok(meta) = fs::metadata(&t_path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        if meta.modified().map(|mt| mt >= cutoff).unwrap_or(true) {
            candidates.push((conv_id, t_path));
        }
    }
    candidates
}

pub(super) fn read_child_deltas(
    brain_root: &Path,
    linked: &[(String, String, u64)],
) -> Vec<ChildTranscriptDelta> {
    let mut deltas = Vec::new();
    for (sub_key, child_id, prev_offset) in linked {
        let Some(child_path) = child_transcript_path(brain_root, child_id) else {
            continue;
        };
        if !child_path.is_file() {
            continue;
        }
        let (new_offset, lines) = read_complete_lines_from(&child_path, *prev_offset);
        if new_offset != *prev_offset || !lines.is_empty() {
            deltas.push(ChildTranscriptDelta {
                sub_key: sub_key.clone(),
                child_path,
                new_offset,
                lines,
            });
        }
    }
    deltas
}

pub(super) fn subagent_key(thread_id: &str, subagent_id: &str) -> String {
    format!("{thread_id}::{subagent_id}")
}

pub(super) fn is_safe_conversation_id(id: &str) -> bool {
    if id.is_empty() || id.contains('/') || id.contains('\\') || id.contains('\0') {
        return false;
    }
    let mut components = Path::new(id).components();
    matches!(components.next(), Some(std::path::Component::Normal(_)))
        && components.next().is_none()
}

pub(super) fn child_transcript_path(brain_root: &Path, conversation_id: &str) -> Option<PathBuf> {
    if !is_safe_conversation_id(conversation_id) {
        return None;
    }
    Some(
        brain_root
            .join(conversation_id)
            .join(".system_generated")
            .join("logs")
            .join("transcript.jsonl"),
    )
}

pub(super) fn has_truncated_fields(val: &Value) -> bool {
    val.get("truncated_fields")
        .and_then(Value::as_array)
        .is_some_and(|arr| !arr.is_empty())
}

pub(super) fn index_truncated_steps(
    transcript_path: &Path,
    needed_steps: &HashSet<u64>,
) -> HashMap<u64, Value> {
    let mut resolved = HashMap::new();
    if needed_steps.is_empty() {
        return resolved;
    }
    let full_path = transcript_path.with_file_name("transcript_full.jsonl");
    let Ok(file) = File::open(full_path) else {
        return resolved;
    };
    let mut reader = BufReader::new(file.take(MAX_FULL_TRANSCRIPT_BYTES));
    let mut line_buf = Vec::new();
    while resolved.len() < needed_steps.len() {
        line_buf.clear();
        let Ok(n) = reader.read_until(b'\n', &mut line_buf) else {
            break;
        };
        if n == 0 {
            break;
        }
        if let Ok(full_val) = serde_json::from_slice::<Value>(&line_buf) {
            if let Some(step_idx) = full_val.get("step_index").and_then(Value::as_u64) {
                if needed_steps.contains(&step_idx) {
                    resolved.insert(step_idx, full_val);
                }
            }
        }
    }
    resolved
}

#[cfg(test)]
pub(super) fn resolve_truncated_line(transcript_path: &Path, val: &Value) -> Option<Value> {
    if !has_truncated_fields(val) {
        return None;
    }
    let step_idx = val.get("step_index").and_then(Value::as_u64)?;
    let needed = HashSet::from([step_idx]);
    index_truncated_steps(transcript_path, &needed).remove(&step_idx)
}

pub(super) fn read_complete_lines_from(path: &Path, prev_offset: u64) -> (u64, Vec<String>) {
    read_complete_lines_from_bounded(path, prev_offset, MAX_TRANSCRIPT_READ_BYTES)
}

pub(super) fn read_complete_lines_from_bounded(
    path: &Path,
    prev_offset: u64,
    max_bytes: usize,
) -> (u64, Vec<String>) {
    if max_bytes == 0 {
        return (prev_offset, Vec::new());
    }
    let Ok(mut file) = File::open(path) else {
        return (prev_offset, Vec::new());
    };
    let Ok(meta) = file.metadata() else {
        return (prev_offset, Vec::new());
    };
    let len = meta.len();
    let start = if len < prev_offset { 0 } else { prev_offset };
    if len == start {
        return (start, Vec::new());
    }
    if file.seek(SeekFrom::Start(start)).is_err() {
        return (start, Vec::new());
    }
    let cap = (len - start).min(max_bytes as u64) as usize;
    let mut buf = Vec::with_capacity(cap);
    if (&file)
        .take(max_bytes as u64)
        .read_to_end(&mut buf)
        .is_err()
    {
        return (start, Vec::new());
    }
    let Some(last_nl) = buf.iter().rposition(|&b| b == b'\n') else {
        if buf.len() < max_bytes {
            return (start, Vec::new());
        }
        let mut skipped = buf.len() as u64;
        let mut discard = [0_u8; 8192];
        loop {
            match file.read(&mut discard) {
                Ok(0) | Err(_) => return (start + skipped, Vec::new()),
                Ok(n) => {
                    if let Some(pos) = discard[..n].iter().position(|&b| b == b'\n') {
                        skipped += (pos as u64) + 1;
                        return (start + skipped, Vec::new());
                    }
                    skipped += n as u64;
                }
            }
        }
    };
    let complete_slice = &buf[..=last_nl];
    let text = String::from_utf8_lossy(complete_slice);
    let lines = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect();
    (start + (last_nl as u64) + 1, lines)
}

#[derive(Debug, PartialEq, Eq)]
pub struct DiscoveredSubagent {
    pub conversation_id: String,
    pub role: Option<String>,
    pub agent_type: Option<String>,
}

pub fn extract_created_subagent(text: &str) -> Option<DiscoveredSubagent> {
    const MARKER: &str = "Created the following subagent:";
    let idx = text.find(MARKER)?;
    let rest = &text[idx + MARKER.len()..];
    let brace_start = rest.find('{')?;
    let val: Value = serde_json::Deserializer::from_str(&rest[brace_start..])
        .into_iter::<Value>()
        .next()?
        .ok()?;
    let conversation_id = val
        .get("conversationId")
        .or_else(|| val.get("conversation_id"))
        .or_else(|| val.get("id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| is_safe_conversation_id(s))?
        .to_string();
    let role = val
        .get("role")
        .or_else(|| val.get("Role"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let agent_type = val
        .get("typeName")
        .or_else(|| val.get("TypeName"))
        .or_else(|| val.get("agentType"))
        .or_else(|| val.get("type"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Some(DiscoveredSubagent {
        conversation_id,
        role,
        agent_type,
    })
}

pub(super) fn extract_message_senders(content: &str) -> Vec<String> {
    let mut senders = Vec::new();
    for line in content.lines() {
        if !line.contains("[Message]") {
            continue;
        }
        if let Some(pos) = line.find("sender=") {
            let after = &line[pos + "sender=".len()..];
            let id: String = after
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .collect();
            if !id.is_empty() {
                senders.push(id);
            }
        }
    }
    senders
}

#[cfg(test)]
pub(super) fn find_matching_unlinked_key(
    entries: &HashMap<String, TrackedEntry>,
    role: Option<&str>,
    agent_type: Option<&str>,
) -> Option<String> {
    find_matching_unlinked_key_for_thread(entries, None, role, agent_type, None)
}

pub(super) fn find_matching_unlinked_key_for_thread(
    entries: &HashMap<String, TrackedEntry>,
    allowed_thread_id: Option<&str>,
    role: Option<&str>,
    agent_type: Option<&str>,
    bound_threads: Option<&HashMap<String, String>>,
) -> Option<String> {
    let mut unlinked: Vec<(&String, &TrackedEntry)> = entries
        .iter()
        .filter(|(_, e)| {
            e.snapshot.status == SubagentStatus::Running
                && e.child_conversation_id.is_none()
                && match allowed_thread_id {
                    Some(tid) => e.thread_id == tid,
                    None => bound_threads.is_none_or(|b| !b.contains_key(&e.thread_id)),
                }
        })
        .collect();
    unlinked.sort_by_key(|(_, e)| e.generation);
    if unlinked.is_empty() {
        return None;
    }

    let multi_thread = allowed_thread_id.is_none()
        && unlinked
            .iter()
            .map(|(_, e)| e.thread_id.as_str())
            .collect::<HashSet<_>>()
            .len()
            > 1;

    if let (Some(r), Some(t)) = (role, agent_type) {
        let matches: Vec<_> = unlinked
            .iter()
            .filter(|(_, e)| {
                e.snapshot.role.eq_ignore_ascii_case(r)
                    && e.snapshot.agent_type.eq_ignore_ascii_case(t)
            })
            .collect();
        if !multi_thread
            || matches
                .iter()
                .map(|(_, e)| &e.thread_id)
                .collect::<HashSet<_>>()
                .len()
                == 1
        {
            if let Some((k, _)) = matches.first() {
                return Some((*k).clone());
            }
        }
    }
    if let Some(r) = role {
        let matches: Vec<_> = unlinked
            .iter()
            .filter(|(_, e)| e.snapshot.role.eq_ignore_ascii_case(r))
            .collect();
        if !multi_thread
            || matches
                .iter()
                .map(|(_, e)| &e.thread_id)
                .collect::<HashSet<_>>()
                .len()
                == 1
        {
            if let Some((k, _)) = matches.first() {
                return Some((*k).clone());
            }
        }
    }
    if let Some(t) = agent_type {
        let matches: Vec<_> = unlinked
            .iter()
            .filter(|(_, e)| e.snapshot.agent_type.eq_ignore_ascii_case(t))
            .collect();
        if matches.len() == 1 {
            return Some(matches[0].0.clone());
        }
    }
    if multi_thread {
        return None;
    }
    unlinked.first().map(|(k, _)| (*k).clone())
}

#[derive(Debug, Default, Clone)]
pub(super) struct TranscriptCorrelation {
    pub(super) session_id: Option<String>,
    pub(super) parent_session_id: Option<String>,
    pub(super) thread_id: Option<String>,
    pub(super) cwd: Option<String>,
}

fn first_non_empty_str(val: &Value, keys: &[&str]) -> Option<String> {
    let lookup = |obj: &Value| {
        keys.iter()
            .find_map(|k| obj.get(*k).and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    lookup(val).or_else(|| val.get("metadata").and_then(lookup))
}

pub(super) fn extract_transcript_correlation(vals: &[Value]) -> TranscriptCorrelation {
    let mut corr = TranscriptCorrelation::default();
    for val in vals {
        if corr.thread_id.is_none() {
            corr.thread_id = first_non_empty_str(val, &["thread_id", "threadId"]);
        }
        if corr.parent_session_id.is_none() {
            corr.parent_session_id = first_non_empty_str(
                val,
                &[
                    "parent_conversation_id",
                    "parentConversationId",
                    "parent_session_id",
                    "parentSessionId",
                ],
            );
        }
        if corr.session_id.is_none() {
            corr.session_id = first_non_empty_str(
                val,
                &[
                    "session_id",
                    "sessionId",
                    "conversation_id",
                    "conversationId",
                ],
            );
        }
        if corr.cwd.is_none() {
            corr.cwd = first_non_empty_str(
                val,
                &["cwd", "workspace_root", "workspaceRoot", "workspace"],
            );
        }
    }
    corr
}

pub(super) fn resolve_parent_owner_thread(
    conv_id: &str,
    prev_owner: Option<&str>,
    corr: &TranscriptCorrelation,
    session_to_thread: &HashMap<String, String>,
    thread_to_session: &HashMap<String, String>,
    cwd_to_threads: &HashMap<String, HashSet<String>>,
    running_threads: &HashSet<String>,
) -> Option<String> {
    if let Some(tid) = session_to_thread.get(conv_id) {
        return Some(tid.clone());
    }
    if let Some(tid) = prev_owner {
        let conflicts = thread_to_session
            .get(tid)
            .is_some_and(|bound| bound != conv_id);
        if !conflicts {
            return Some(tid.to_string());
        }
    }
    if let Some(ref tid) = corr.thread_id {
        let conflicts = thread_to_session
            .get(tid)
            .is_some_and(|bound| bound != conv_id);
        if running_threads.contains(tid) && !conflicts {
            return Some(tid.clone());
        }
    }
    if let Some(ref sid) = corr.session_id {
        if let Some(tid) = session_to_thread.get(sid) {
            let conflicts = thread_to_session
                .get(tid)
                .is_some_and(|bound| bound != conv_id);
            if !conflicts {
                return Some(tid.clone());
            }
        }
    }
    if let Some(ref cwd) = corr.cwd {
        if let Some(threads) = cwd_to_threads.get(cwd) {
            let candidates: Vec<&String> = threads
                .iter()
                .filter(|t| running_threads.contains(*t) && !thread_to_session.contains_key(*t))
                .collect();
            if candidates.len() == 1 {
                return Some(candidates[0].clone());
            }
        }
    }
    None
}

pub(super) struct ParsedParentLines {
    pub(super) correlation: TranscriptCorrelation,
    pub(super) invocations: Vec<(Option<String>, Option<String>)>,
    pub(super) discoveries: Vec<(DiscoveredSubagent, bool)>,
    pub(super) senders: Vec<String>,
}

pub(super) fn parse_parent_transcript_lines(
    brain_root: &Path,
    t_path: &Path,
    lines: &[String],
    stale_child_cutoff: SystemTime,
) -> ParsedParentLines {
    let parsed_vals: Vec<Value> = lines
        .iter()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect();
    let correlation = extract_transcript_correlation(&parsed_vals);
    let needed_steps: HashSet<u64> = parsed_vals
        .iter()
        .filter(|val| has_truncated_fields(val))
        .filter_map(|val| val.get("step_index").and_then(Value::as_u64))
        .collect();
    let resolved_steps = index_truncated_steps(t_path, &needed_steps);

    let mut invocations = Vec::new();
    let mut discoveries = Vec::new();
    let mut senders = Vec::new();

    for val in &parsed_vals {
        let item = val
            .get("step_index")
            .and_then(Value::as_u64)
            .filter(|_| has_truncated_fields(val))
            .and_then(|idx| resolved_steps.get(&idx))
            .unwrap_or(val);

        if let Some(calls) = item.get("tool_calls").and_then(Value::as_array) {
            for tc in calls {
                if tc
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .contains("invoke_subagent")
                {
                    let args = tc.get("args");
                    let role = args
                        .and_then(|a| a.get("Role").or_else(|| a.get("role")))
                        .and_then(Value::as_str)
                        .map(|s| s.trim_matches('"').trim().to_string())
                        .filter(|s| !s.is_empty());
                    let ty = args
                        .and_then(|a| a.get("TypeName").or_else(|| a.get("typeName")))
                        .and_then(Value::as_str)
                        .map(|s| s.trim_matches('"').trim().to_string())
                        .filter(|s| !s.is_empty());
                    invocations.push((role, ty));
                }
            }
        }

        if let Some(content) = item.get("content").and_then(Value::as_str) {
            if let Some(discovered) = extract_created_subagent(content) {
                let child_dir = brain_root.join(&discovered.conversation_id);
                let child_is_stale = fs::metadata(&child_dir)
                    .and_then(|m| m.modified())
                    .map(|mt| mt < stale_child_cutoff)
                    .unwrap_or(true);
                discoveries.push((discovered, child_is_stale));
            }
            senders.extend(extract_message_senders(content));
        }
    }

    ParsedParentLines {
        correlation,
        invocations,
        discoveries,
        senders,
    }
}

pub(super) fn child_conflicts_with_owner(
    corr: &TranscriptCorrelation,
    owner_thread_id: &str,
    bound_session_id: Option<&str>,
) -> bool {
    if let Some(ref tid) = corr.thread_id {
        if tid != owner_thread_id {
            return true;
        }
    }
    if let (Some(bound_sid), Some(ref parent_sid)) = (bound_session_id, &corr.parent_session_id) {
        if parent_sid != bound_sid {
            return true;
        }
    }
    false
}

pub fn shorten_model_name(raw: &str) -> String {
    let base = raw.trim().rsplit('/').next().unwrap_or(raw.trim());
    let without_at = base.split('@').next().unwrap_or(base);
    let mut result = without_at.to_string();

    if let Some(idx) = result.find("-preview") {
        result.truncate(idx);
    }
    if let Some(idx) = result.find("-exp-") {
        result.truncate(idx);
    }
    if let Some((head, tail)) = result.rsplit_once('-') {
        if tail.len() == 8 && tail.chars().all(|c| c.is_ascii_digit()) {
            result = head.to_string();
        }
    }
    result
}

fn strip_extra_quotes(s: &str) -> &str {
    s.trim().trim_matches('"')
}

fn format_tool_activity(tc: &Value) -> Option<String> {
    let name = tc
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let args = tc.get("args");
    let detail = args.and_then(|a| {
        if let Some(p) = a
            .get("Path")
            .or_else(|| a.get("path"))
            .and_then(Value::as_str)
        {
            let clean = strip_extra_quotes(p);
            return Path::new(clean)
                .file_name()
                .and_then(|f| f.to_str())
                .map(str::to_string)
                .filter(|s| !s.is_empty());
        }
        if let Some(cmd) = a
            .get("CommandLine")
            .or_else(|| a.get("command"))
            .and_then(Value::as_str)
        {
            let clean = strip_extra_quotes(cmd);
            return Some(truncate_chars(clean, 28));
        }
        if let Some(q) = a
            .get("query")
            .or_else(|| a.get("Query"))
            .and_then(Value::as_str)
        {
            let clean = strip_extra_quotes(q);
            return Some(truncate_chars(clean, 28));
        }
        None
    });
    Some(match detail {
        Some(d) if !d.is_empty() => format!("{name} {d}"),
        _ => name.to_string(),
    })
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let single_line: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = single_line.chars();
    let taken: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() && max_chars > 1 {
        let mut out: String = taken.chars().take(max_chars - 1).collect();
        out.push('…');
        out
    } else {
        taken
    }
}

pub(super) fn extract_child_activity(val: &Value) -> Option<String> {
    if let Some(calls) = val.get("tool_calls").and_then(Value::as_array) {
        if let Some(last_tc) = calls.last() {
            if let Some(act) = format_tool_activity(last_tc) {
                return Some(act);
            }
        }
    }
    if let Some(name) = val
        .get("tool_name")
        .or_else(|| val.get("name"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        return Some(name.trim().to_string());
    }
    if let Some(thinking) = val.get("thinking").and_then(Value::as_str) {
        let snippet = truncate_chars(thinking, 36);
        if !snippet.is_empty() {
            return Some(format!("thinking: {snippet}"));
        }
    }
    None
}

pub(super) fn detect_child_terminal_state(val: &Value) -> Option<(SubagentStatus, String)> {
    let ty = val.get("type").and_then(Value::as_str).unwrap_or("");
    let status = val.get("status").and_then(Value::as_str).unwrap_or("");

    if ty.eq_ignore_ascii_case("ERROR")
        || ty.eq_ignore_ascii_case("FAILED")
        || ty.eq_ignore_ascii_case("TASK_FAILED")
        || status.eq_ignore_ascii_case("ERROR")
        || status.eq_ignore_ascii_case("FAILED")
    {
        let err_act = val
            .get("error")
            .or_else(|| val.get("content"))
            .and_then(Value::as_str)
            .map(|s| truncate_chars(s, 40))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "failed".to_string());
        return Some((SubagentStatus::Failed, err_act));
    }

    if ty.eq_ignore_ascii_case("COMPLETED")
        || ty.eq_ignore_ascii_case("FINAL_RESPONSE")
        || ty.eq_ignore_ascii_case("TURN_COMPLETE")
        || ty.eq_ignore_ascii_case("TASK_COMPLETE")
    {
        return Some((SubagentStatus::Completed, "done".to_string()));
    }

    if ty == "PLANNER_RESPONSE" && status.eq_ignore_ascii_case("DONE") {
        let no_tool_calls = val
            .get("tool_calls")
            .and_then(Value::as_array)
            .is_none_or(|arr| arr.is_empty());
        let has_final_text = val
            .get("response")
            .or_else(|| val.get("content"))
            .or_else(|| val.get("text"))
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
        if no_tool_calls && has_final_text {
            return Some((SubagentStatus::Completed, "done".to_string()));
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use grein_core::port::dto::{SubagentSnapshot, SubagentStatus, TuiEngineEvent};
    use serde_json::{json, Value};

    use super::super::SubagentWatcher;

    fn write_jsonl(path: &Path, lines: &[Value]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("mkdir");
        }
        let mut body = String::new();
        for l in lines {
            body.push_str(&serde_json::to_string(l).expect("json"));
            body.push('\n');
        }
        fs::write(path, body).expect("write jsonl");
    }

    fn snap(id: &str, role: &str, agent_type: &str) -> SubagentSnapshot {
        SubagentSnapshot {
            id: id.to_string(),
            role: role.to_string(),
            agent_type: agent_type.to_string(),
            model: None,
            activity: Some("running".to_string()),
            status: SubagentStatus::Running,
            started_at_ms: 1000,
            completed_at_ms: None,
        }
    }

    #[test]
    fn concurrent_threads_with_identical_subagent_roles_do_not_cross_contaminate() {
        let temp = tempfile::tempdir().expect("tempdir");
        let brain = temp.path().join("brain");

        // Thread A has an older unlinked subagent ("sa-a") with role "Researcher",
        // but Thread A's ACP session ("sess-a") has NOT spawned its child yet.
        // Thread B has a bound session ("sess-b") which spawns "child-b" with role "Researcher".
        let parent_b_log = brain.join("sess-b/.system_generated/logs/transcript.jsonl");
        let child_b_log = brain.join("child-b/.system_generated/logs/transcript.jsonl");
        write_jsonl(
            &parent_b_log,
            &[
                json!({
                    "step_index": 1,
                    "type": "PLANNER_RESPONSE",
                    "status": "DONE",
                    "tool_calls": [{
                        "name": "invoke_subagent",
                        "args": {"Role": "Researcher", "TypeName": "research"}
                    }]
                }),
                json!({
                    "step_index": 2,
                    "type": "GENERIC",
                    "status": "DONE",
                    "content": "Created the following subagent:\n{\"conversationId\":\"child-b\"}"
                }),
            ],
        );
        write_jsonl(
            &child_b_log,
            &[json!({
                "step_index": 1,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "model": "claude-sonnet-4-5",
                "tool_calls": [{"name": "read_file", "args": {"Path": "/repo/b_only.rs"}}]
            })],
        );

        let events = Arc::new(Mutex::new(Vec::<TuiEngineEvent>::new()));
        let events_cb = Arc::clone(&events);
        let watcher = SubagentWatcher::with_timings(
            brain,
            Arc::new(move |ev| events_cb.lock().unwrap().push(ev)),
            Duration::from_millis(500),
            Duration::from_millis(50),
        );

        watcher.bind_thread_session("thread-a", "sess-a", Some("/repo/a"));
        watcher.bind_thread_session("thread-b", "sess-b", Some("/repo/b"));
        watcher.register_subagent("thread-a", snap("sa-a", "Researcher", "research"));
        watcher.register_subagent("thread-b", snap("sa-b", "Researcher", "research"));

        watcher.poll_once();

        assert!(
            !watcher.is_confirmed_running("thread-a", "sa-a"),
            "thread-b's child-b must NEVER be linked to thread-a's sa-a"
        );
        assert!(
            watcher.is_confirmed_running("thread-b", "sa-b"),
            "thread-b's sa-b must be linked to sess-b's child-b"
        );

        let evs = events.lock().unwrap();
        assert!(
            !evs.iter().any(|e| matches!(
                e,
                TuiEngineEvent::SubagentUpdated { thread_id, .. } if thread_id == "thread-a"
            )),
            "thread-a must not receive child-b events: {evs:?}"
        );
        assert!(
            evs.iter().any(|e| matches!(
                e,
                TuiEngineEvent::SubagentUpdated { thread_id, subagent }
                    if thread_id == "thread-b"
                        && subagent.id == "sa-b"
                        && subagent.activity.as_deref() == Some("read_file b_only.rs")
            )),
            "thread-b must receive child-b activity: {evs:?}"
        );

        watcher.shutdown();
    }

    #[test]
    fn unrelated_brain_conversation_does_not_hijack_bound_thread_subagent() {
        let temp = tempfile::tempdir().expect("tempdir");
        let brain = temp.path().join("brain");

        // An unrelated external conversation in brain/ produces a subagent with a completely different role.
        let rogue_log = brain.join("rogue-conv/.system_generated/logs/transcript.jsonl");
        let rogue_child = brain.join("rogue-child/.system_generated/logs/transcript.jsonl");
        write_jsonl(
            &rogue_log,
            &[json!({
                "step_index": 1,
                "type": "GENERIC",
                "status": "DONE",
                "content": "Created the following subagent:\n{\"conversationId\":\"rogue-child\",\"role\":\"Unrelated\",\"typeName\":\"other\"}"
            })],
        );
        write_jsonl(
            &rogue_child,
            &[json!({"step_index": 1, "type": "ERROR", "error": "rogue crash"})],
        );

        let events = Arc::new(Mutex::new(Vec::<TuiEngineEvent>::new()));
        let events_cb = Arc::clone(&events);
        let watcher = SubagentWatcher::with_timings(
            brain,
            Arc::new(move |ev| events_cb.lock().unwrap().push(ev)),
            Duration::from_millis(500),
            Duration::from_millis(50),
        );

        watcher.bind_thread_session("thread-a", "sess-a", Some("/repo/a"));
        watcher.register_subagent("thread-a", snap("sa-a", "Auditor", "research"));
        watcher.poll_once();

        assert!(
            !watcher.is_confirmed_running("thread-a", "sa-a"),
            "unrelated conversation must not link to bound thread-a"
        );
        assert!(
            events.lock().unwrap().is_empty(),
            "unrelated conversation must not emit events for thread-a: {:?}",
            *events.lock().unwrap()
        );
        watcher.shutdown();
    }

    #[test]
    fn resolve_parent_owner_thread_ignores_parent_session_id_and_checks_conflicts() {
        use std::collections::{HashMap, HashSet};

        use super::{resolve_parent_owner_thread, TranscriptCorrelation};

        let mut session_to_thread = HashMap::new();
        session_to_thread.insert("parent-acp-sid".to_string(), "thread-a".to_string());
        let mut thread_to_session = HashMap::new();
        thread_to_session.insert("thread-a".to_string(), "parent-conv".to_string());
        let mut running_threads = HashSet::new();
        running_threads.insert("thread-a".to_string());

        let fork_corr = TranscriptCorrelation {
            session_id: Some("parent-acp-sid".to_string()),
            parent_session_id: Some("parent-acp-sid".to_string()),
            ..Default::default()
        };
        assert_eq!(
            resolve_parent_owner_thread(
                "child-or-fork-conv",
                None,
                &fork_corr,
                &session_to_thread,
                &thread_to_session,
                &HashMap::new(),
                &running_threads,
            ),
            None,
            "child or fork transcript bound to a different conv_id must not steal parent thread"
        );

        let only_parent_ref = TranscriptCorrelation {
            parent_session_id: Some("parent-acp-sid".to_string()),
            ..Default::default()
        };
        let empty_bound = HashMap::new();
        assert_eq!(
            resolve_parent_owner_thread(
                "child-or-fork-conv",
                None,
                &only_parent_ref,
                &session_to_thread,
                &empty_bound,
                &HashMap::new(),
                &running_threads,
            ),
            None,
            "parent_session_id alone must never identify a transcript as the parent owner"
        );
    }
}
