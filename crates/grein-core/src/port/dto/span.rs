use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::CoreError;

pub const EXECUTION_SPAN_SCHEMA_VERSION: &str = "grein.span/v1";
pub const DEFAULT_MAX_TRACE_TURNS: usize = 50;
pub const DEFAULT_MAX_TRACE_SPANS_PER_THREAD: usize = 5_000;

fn default_schema_version() -> String {
    EXECUTION_SPAN_SCHEMA_VERSION.to_string()
}

pub fn validate_schema_version(version: &str) -> crate::error::Result<()> {
    if version == EXECUTION_SPAN_SCHEMA_VERSION {
        Ok(())
    } else {
        Err(CoreError::Validation(format!(
            "Unsupported execution span schema_version: {version}"
        )))
    }
}

fn deserialize_schema_version<'de, D>(deserializer: D) -> std::result::Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let version = String::deserialize(deserializer)?;
    validate_schema_version(&version).map_err(serde::de::Error::custom)?;
    Ok(version)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpanKind {
    Turn,
    Subagent,
    Tool,
    WaitPermission,
    Phase,
    Shell,
}

impl SpanKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Turn => "turn",
            Self::Subagent => "subagent",
            Self::Tool => "tool",
            Self::WaitPermission => "wait_permission",
            Self::Phase => "phase",
            Self::Shell => "shell",
        }
    }
}

impl fmt::Display for SpanKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for SpanKind {
    type Err = CoreError;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s {
            "turn" => Ok(Self::Turn),
            "subagent" => Ok(Self::Subagent),
            "tool" => Ok(Self::Tool),
            "wait_permission" => Ok(Self::WaitPermission),
            "phase" => Ok(Self::Phase),
            "shell" => Ok(Self::Shell),
            other => Err(CoreError::Validation(format!(
                "Unknown span kind: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpanPhase {
    Connecting,
    Thinking,
    Running,
    Streaming,
    WaitingPermission,
    Cancelling,
    Completed,
    Cancelled,
    Failed,
}

impl SpanPhase {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Connecting => "connecting",
            Self::Thinking => "thinking",
            Self::Running => "running",
            Self::Streaming => "streaming",
            Self::WaitingPermission => "waiting_permission",
            Self::Cancelling => "cancelling",
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
        }
    }

    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Cancelled | Self::Failed)
    }
}

impl fmt::Display for SpanPhase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for SpanPhase {
    type Err = CoreError;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s {
            "connecting" => Ok(Self::Connecting),
            "thinking" => Ok(Self::Thinking),
            "running" => Ok(Self::Running),
            "streaming" => Ok(Self::Streaming),
            "waiting_permission" => Ok(Self::WaitingPermission),
            "cancelling" => Ok(Self::Cancelling),
            "completed" => Ok(Self::Completed),
            "cancelled" => Ok(Self::Cancelled),
            "failed" => Ok(Self::Failed),
            other => Err(CoreError::Validation(format!(
                "Unknown span phase: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionSpan {
    #[serde(
        default = "default_schema_version",
        deserialize_with = "deserialize_schema_version"
    )]
    pub schema_version: String,
    pub trace_id: String,
    pub span_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_span_id: Option<String>,
    pub thread_id: String,
    pub kind: SpanKind,
    pub name: String,
    pub phase: SpanPhase,
    pub started_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub file_paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl ExecutionSpan {
    pub fn from_ndjson_line(line: &str) -> std::result::Result<Self, serde_json::Error> {
        serde_json::from_str(line.trim())
    }

    pub fn duration_ms(&self, now_ms: u64) -> u64 {
        self.ended_at_ms
            .unwrap_or(now_ms)
            .saturating_sub(self.started_at_ms)
    }
}

pub fn encode_spans_ndjson(
    spans: &[ExecutionSpan],
) -> std::result::Result<String, serde_json::Error> {
    if spans.is_empty() {
        return Ok(String::new());
    }
    let mut out = String::new();
    for span in spans {
        out.push_str(&serde_json::to_string(span)?);
        out.push('\n');
    }
    Ok(out)
}

pub fn decode_spans_ndjson(raw: &str) -> std::result::Result<Vec<ExecutionSpan>, serde_json::Error> {
    let mut spans = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        spans.push(ExecutionSpan::from_ndjson_line(trimmed)?);
    }
    Ok(spans)
}

pub fn summarize_subagent_children(children: &[&ExecutionSpan]) -> String {
    let mut tool_counts: Vec<(&str, usize)> = Vec::new();
    for child in children {
        if !matches!(child.kind, SpanKind::Tool | SpanKind::Shell) {
            continue;
        }
        if let Some((_, count)) = tool_counts
            .iter_mut()
            .find(|(name, _)| *name == child.name.as_str())
        {
            *count += 1;
        } else {
            tool_counts.push((child.name.as_str(), 1));
        }
    }

    let has_active = children.iter().any(|child| !child.phase.is_terminal());
    let has_failed = children.iter().any(|child| child.phase == SpanPhase::Failed);
    let has_cancelled = children
        .iter()
        .any(|child| child.phase == SpanPhase::Cancelled);

    if tool_counts.is_empty() {
        if children.is_empty() || has_active {
            return "active".to_string();
        }
        if has_failed {
            return "failed ✗".to_string();
        }
        if has_cancelled {
            return "cancelled ⊘".to_string();
        }
        return "done".to_string();
    }

    let grouped = tool_counts
        .into_iter()
        .map(|(name, count)| format!("{name}({count})"))
        .collect::<Vec<_>>()
        .join(" · ");

    let marker = if has_active {
        "…"
    } else if has_failed {
        "✗"
    } else if has_cancelled {
        "⊘"
    } else {
        "✓"
    };

    format!("{grouped} {marker}")
}

pub fn topological_order_spans(spans: Vec<ExecutionSpan>) -> Vec<ExecutionSpan> {
    let n = spans.len();
    if n <= 1 {
        return spans;
    }

    let id_to_idx: HashMap<&str, usize> = spans
        .iter()
        .enumerate()
        .map(|(idx, span)| (span.span_id.as_str(), idx))
        .collect();

    let mut children: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut in_degree = vec![0usize; n];
    for (idx, span) in spans.iter().enumerate() {
        if let Some(parent_id) = span.parent_span_id.as_deref() {
            if let Some(&parent_idx) = id_to_idx.get(parent_id) {
                if parent_idx != idx {
                    children[parent_idx].push(idx);
                    in_degree[idx] = 1;
                }
            }
        }
    }

    let mut ready = BinaryHeap::new();
    for (idx, &deg) in in_degree.iter().enumerate() {
        if deg == 0 {
            ready.push(Reverse(idx));
        }
    }

    let mut ordered_indices = Vec::with_capacity(n);
    let mut emitted = vec![false; n];
    while let Some(Reverse(idx)) = ready.pop() {
        emitted[idx] = true;
        ordered_indices.push(idx);
        for &child_idx in &children[idx] {
            in_degree[child_idx] -= 1;
            if in_degree[child_idx] == 0 {
                ready.push(Reverse(child_idx));
            }
        }
    }

    if ordered_indices.len() < n {
        for (idx, &was_emitted) in emitted.iter().enumerate() {
            if !was_emitted {
                ordered_indices.push(idx);
            }
        }
    }

    let mut slots: Vec<Option<ExecutionSpan>> = spans.into_iter().map(Some).collect();
    ordered_indices
        .into_iter()
        .filter_map(|idx| slots[idx].take())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_span(span_id: &str, kind: SpanKind, name: &str, phase: SpanPhase) -> ExecutionSpan {
        ExecutionSpan {
            schema_version: EXECUTION_SPAN_SCHEMA_VERSION.to_string(),
            trace_id: "trace-1".to_string(),
            span_id: span_id.to_string(),
            parent_span_id: None,
            thread_id: "thread-1".to_string(),
            kind,
            name: name.to_string(),
            phase,
            started_at_ms: 1_000,
            ended_at_ms: None,
            input_tokens: None,
            output_tokens: None,
            summary: None,
            detail: None,
            file_paths: Vec::new(),
            exit_code: None,
            error: None,
        }
    }

    #[test]
    fn span_kind_display_from_str_and_serde_roundtrip() {
        let cases = [
            (SpanKind::Turn, "turn"),
            (SpanKind::Subagent, "subagent"),
            (SpanKind::Tool, "tool"),
            (SpanKind::WaitPermission, "wait_permission"),
            (SpanKind::Phase, "phase"),
            (SpanKind::Shell, "shell"),
        ];
        for (kind, wire) in cases {
            assert_eq!(kind.as_str(), wire);
            assert_eq!(kind.to_string(), wire);
            assert_eq!(wire.parse::<SpanKind>().expect("parse kind"), kind);
            let encoded = serde_json::to_string(&kind).expect("encode kind");
            assert_eq!(encoded, format!("\"{wire}\""));
            let decoded: SpanKind = serde_json::from_str(&encoded).expect("decode kind");
            assert_eq!(decoded, kind);
        }
        assert!("unknown".parse::<SpanKind>().is_err());
    }

    #[test]
    fn span_phase_display_from_str_terminal_and_serde_roundtrip() {
        let cases = [
            (SpanPhase::Connecting, "connecting", false),
            (SpanPhase::Thinking, "thinking", false),
            (SpanPhase::Running, "running", false),
            (SpanPhase::Streaming, "streaming", false),
            (SpanPhase::WaitingPermission, "waiting_permission", false),
            (SpanPhase::Cancelling, "cancelling", false),
            (SpanPhase::Completed, "completed", true),
            (SpanPhase::Cancelled, "cancelled", true),
            (SpanPhase::Failed, "failed", true),
        ];
        for (phase, wire, terminal) in cases {
            assert_eq!(phase.as_str(), wire);
            assert_eq!(phase.to_string(), wire);
            assert_eq!(phase.is_terminal(), terminal);
            assert_eq!(wire.parse::<SpanPhase>().expect("parse phase"), phase);
            let encoded = serde_json::to_string(&phase).expect("encode phase");
            assert_eq!(encoded, format!("\"{wire}\""));
            let decoded: SpanPhase = serde_json::from_str(&encoded).expect("decode phase");
            assert_eq!(decoded, phase);
        }
        assert!("bogus".parse::<SpanPhase>().is_err());
    }

    #[test]
    fn execution_span_serde_roundtrip_and_duration_ms() {
        let minimal = sample_span("s-1", SpanKind::Turn, "turn", SpanPhase::Running);
        assert_eq!(minimal.duration_ms(1_750), 750);
        assert_eq!(minimal.duration_ms(500), 0);

        let minimal_json = serde_json::to_string(&minimal).expect("serialize minimal");
        assert!(!minimal_json.contains("parent_span_id"));
        assert!(!minimal_json.contains("file_paths"));
        let decoded_minimal: ExecutionSpan =
            serde_json::from_str(&minimal_json).expect("deserialize minimal");
        assert_eq!(decoded_minimal, minimal);

        let missing_version_json = r#"{"trace_id":"t","span_id":"s","thread_id":"th","kind":"shell","name":"cargo test","phase":"completed","started_at_ms":10,"ended_at_ms":25}"#;
        let decoded_default_ver: ExecutionSpan =
            serde_json::from_str(missing_version_json).expect("deserialize without schema_version");
        assert_eq!(
            decoded_default_ver.schema_version,
            EXECUTION_SPAN_SCHEMA_VERSION
        );
        assert_eq!(decoded_default_ver.duration_ms(999), 15);

        let full = ExecutionSpan {
            schema_version: EXECUTION_SPAN_SCHEMA_VERSION.to_string(),
            trace_id: "trace-9".to_string(),
            span_id: "span-9".to_string(),
            parent_span_id: Some("span-0".to_string()),
            thread_id: "thread-9".to_string(),
            kind: SpanKind::Tool,
            name: "Edit".to_string(),
            phase: SpanPhase::Failed,
            started_at_ms: 100,
            ended_at_ms: Some(350),
            input_tokens: Some(42),
            output_tokens: Some(17),
            summary: Some("edited lib.rs".to_string()),
            detail: Some("replaced export".to_string()),
            file_paths: vec!["src/lib.rs".to_string()],
            exit_code: Some(1),
            error: Some("patch rejected".to_string()),
        };
        assert_eq!(full.duration_ms(9_999), 250);
        let full_json = serde_json::to_string(&full).expect("serialize full");
        let decoded_full: ExecutionSpan =
            serde_json::from_str(&full_json).expect("deserialize full");
        assert_eq!(decoded_full, full);
    }

    #[test]
    fn ndjson_encode_and_decode_roundtrip() {
        assert_eq!(encode_spans_ndjson(&[]).expect("encode empty"), "");
        assert_eq!(decode_spans_ndjson("\n  \n").expect("decode blank"), vec![]);

        let s1 = sample_span("s-1", SpanKind::Turn, "turn", SpanPhase::Running);
        let mut s2 = sample_span("s-2", SpanKind::Tool, "Read", SpanPhase::Completed);
        s2.parent_span_id = Some("s-1".to_string());
        s2.ended_at_ms = Some(1_120);

        let ndjson = encode_spans_ndjson(&[s1.clone(), s2.clone()]).expect("encode ndjson");
        assert!(ndjson.ends_with('\n'));
        assert_eq!(ndjson.lines().count(), 2);

        let with_blanks = format!("\n{ndjson}\n  \n");
        let decoded = decode_spans_ndjson(&with_blanks).expect("decode ndjson");
        assert_eq!(decoded, vec![s1, s2]);
        assert!(decode_spans_ndjson("{not-json}").is_err());

        let bad_version = r#"{"schema_version":"grein.span/v2","trace_id":"t","span_id":"s","thread_id":"th","kind":"tool","name":"Read","phase":"completed","started_at_ms":10}"#;
        assert!(ExecutionSpan::from_ndjson_line(bad_version).is_err());
        assert!(decode_spans_ndjson(bad_version).is_err());
        assert!(serde_json::from_str::<ExecutionSpan>(bad_version).is_err());
    }

    #[test]
    fn summarize_subagent_children_groups_and_marks_status() {
        assert_eq!(summarize_subagent_children(&[]), "active");

        let phase_active = sample_span("p-1", SpanKind::Phase, "thinking", SpanPhase::Thinking);
        assert_eq!(summarize_subagent_children(&[&phase_active]), "active");

        let phase_done = sample_span("p-2", SpanKind::Phase, "thinking", SpanPhase::Completed);
        assert_eq!(summarize_subagent_children(&[&phase_done]), "done");

        let r1 = sample_span("t-1", SpanKind::Tool, "Read", SpanPhase::Completed);
        let e1 = sample_span("t-2", SpanKind::Tool, "Edit", SpanPhase::Completed);
        let r2 = sample_span("t-3", SpanKind::Tool, "Read", SpanPhase::Completed);
        let r3 = sample_span("t-4", SpanKind::Tool, "Read", SpanPhase::Completed);
        let e2 = sample_span("t-5", SpanKind::Tool, "Edit", SpanPhase::Running);

        let active_summary =
            summarize_subagent_children(&[&phase_done, &r1, &e1, &r2, &r3, &e2]);
        assert_eq!(active_summary, "Read(3) · Edit(2) …");

        let e2_done = sample_span("t-5", SpanKind::Tool, "Edit", SpanPhase::Completed);
        let ok_summary = summarize_subagent_children(&[&r1, &e1, &r2, &r3, &e2_done]);
        assert_eq!(ok_summary, "Read(3) · Edit(2) ✓");

        let sh_fail = sample_span("t-6", SpanKind::Shell, "Bash", SpanPhase::Failed);
        let fail_summary = summarize_subagent_children(&[&r1, &sh_fail]);
        assert_eq!(fail_summary, "Read(1) · Bash(1) ✗");
        assert!(!fail_summary.contains('\u{2716}'));

        let sh_cancel = sample_span("t-7", SpanKind::Shell, "Bash", SpanPhase::Cancelled);
        let cancel_summary = summarize_subagent_children(&[&r1, &sh_cancel]);
        assert_eq!(cancel_summary, "Read(1) · Bash(1) ⊘");
    }

    #[test]
    fn topological_order_spans_orders_parents_before_children_and_handles_cycles() {
        assert!(topological_order_spans(Vec::new()).is_empty());

        let turn = sample_span("z-turn", SpanKind::Turn, "turn", SpanPhase::Running);
        let mut sub = sample_span("m-sub", SpanKind::Subagent, "sub", SpanPhase::Running);
        sub.parent_span_id = Some("z-turn".to_string());
        let mut tool = sample_span("a-tool", SpanKind::Tool, "Read", SpanPhase::Completed);
        tool.parent_span_id = Some("m-sub".to_string());

        let ordered = topological_order_spans(vec![tool, sub, turn]);
        let ids: Vec<&str> = ordered.iter().map(|s| s.span_id.as_str()).collect();
        assert_eq!(ids, vec!["z-turn", "m-sub", "a-tool"]);

        let mut c1 = sample_span("c-1", SpanKind::Tool, "A", SpanPhase::Running);
        c1.parent_span_id = Some("c-2".to_string());
        let mut c2 = sample_span("c-2", SpanKind::Tool, "B", SpanPhase::Running);
        c2.parent_span_id = Some("c-1".to_string());
        let cycle_ordered = topological_order_spans(vec![c1, c2]);
        let cycle_ids: Vec<&str> = cycle_ordered.iter().map(|s| s.span_id.as_str()).collect();
        assert_eq!(cycle_ids, vec!["c-1", "c-2"]);
    }
}
