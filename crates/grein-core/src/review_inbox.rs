use std::fmt;
use std::path::{Component, Path};
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::{CoreError, Result};
pub use crate::model::ReviewItemId;
use crate::model::ThreadId;

pub const MAX_REVIEW_TITLE_CHARS: usize = 200;
pub const MAX_REVIEW_SUMMARY_CHARS: usize = 4_000;
pub const MAX_REVIEW_RESOLUTION_NOTE_CHARS: usize = 2_000;
pub const MAX_REVIEW_DEDUPE_KEY_CHARS: usize = 256;
pub const MAX_REVIEW_SOURCE_AGENT_CHARS: usize = 128;
pub const MAX_REVIEW_TARGET_CHARS: usize = 2_048;
pub const MAX_REVIEW_WORKSPACE_ROOT_CHARS: usize = 2_048;
pub const DEFAULT_REVIEW_INBOX_LIMIT: usize = 50;
pub const MAX_REVIEW_INBOX_LIMIT: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewItemKind {
    Pr,
    Artifact,
    Decision,
    Blocker,
}

impl ReviewItemKind {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Pr => "pr",
            Self::Artifact => "artifact",
            Self::Decision => "decision",
            Self::Blocker => "blocker",
        }
    }
}

impl fmt::Display for ReviewItemKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ReviewItemKind {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self> {
        match s {
            "pr" => Ok(Self::Pr),
            "artifact" => Ok(Self::Artifact),
            "decision" => Ok(Self::Decision),
            "blocker" => Ok(Self::Blocker),
            other => Err(CoreError::Validation(format!(
                "unknown review item kind: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewItemStatus {
    #[default]
    Pending,
    InReview,
    Approved,
    ChangesRequested,
    Dismissed,
}

impl ReviewItemStatus {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InReview => "in_review",
            Self::Approved => "approved",
            Self::ChangesRequested => "changes_requested",
            Self::Dismissed => "dismissed",
        }
    }

    #[must_use]
    pub const fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Approved | Self::ChangesRequested | Self::Dismissed
        )
    }
}

impl fmt::Display for ReviewItemStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ReviewItemStatus {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self> {
        match s {
            "pending" => Ok(Self::Pending),
            "in_review" => Ok(Self::InReview),
            "approved" => Ok(Self::Approved),
            "changes_requested" => Ok(Self::ChangesRequested),
            "dismissed" => Ok(Self::Dismissed),
            other => Err(CoreError::Validation(format!(
                "unknown review item status: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewItemPriority {
    Critical,
    High,
    #[default]
    Normal,
    Low,
}

impl ReviewItemPriority {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Critical => "critical",
            Self::High => "high",
            Self::Normal => "normal",
            Self::Low => "low",
        }
    }

    #[must_use]
    pub const fn sort_rank(&self) -> u8 {
        match self {
            Self::Critical => 0,
            Self::High => 1,
            Self::Normal => 2,
            Self::Low => 3,
        }
    }
}

impl fmt::Display for ReviewItemPriority {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ReviewItemPriority {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self> {
        match s {
            "critical" => Ok(Self::Critical),
            "high" => Ok(Self::High),
            "normal" => Ok(Self::Normal),
            "low" => Ok(Self::Low),
            other => Err(CoreError::Validation(format!(
                "unknown review item priority: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewItem {
    pub id: ReviewItemId,
    pub kind: ReviewItemKind,
    pub status: ReviewItemStatus,
    pub priority: ReviewItemPriority,
    pub title: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dedupe_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<ThreadId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution_note: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpsertReviewItemInput {
    pub kind: ReviewItemKind,
    pub title: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub priority: ReviewItemPriority,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dedupe_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<ThreadId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_agent: Option<String>,
}

impl UpsertReviewItemInput {
    pub fn normalized_and_validated(&self) -> Result<Self> {
        let mut violations = Vec::new();
        let title = validate_required_single_line(
            "title",
            &self.title,
            MAX_REVIEW_TITLE_CHARS,
            &mut violations,
        );
        let summary = validate_multiline_text(
            "summary",
            &self.summary,
            MAX_REVIEW_SUMMARY_CHARS,
            &mut violations,
        );
        let target = validate_optional_target(self.target.as_deref(), false, &mut violations);
        let dedupe_key = validate_optional_single_line(
            "dedupe_key",
            self.dedupe_key.as_deref(),
            MAX_REVIEW_DEDUPE_KEY_CHARS,
            &mut violations,
        );
        let workspace_root = validate_optional_single_line(
            "workspace_root",
            self.workspace_root.as_deref(),
            MAX_REVIEW_WORKSPACE_ROOT_CHARS,
            &mut violations,
        );
        let source_agent = validate_optional_single_line(
            "source_agent",
            self.source_agent.as_deref(),
            MAX_REVIEW_SOURCE_AGENT_CHARS,
            &mut violations,
        );

        finish_validation(violations)?;

        Ok(Self {
            kind: self.kind,
            title,
            summary,
            priority: self.priority,
            target,
            dedupe_key,
            workspace_root,
            thread_id: self.thread_id,
            source_agent,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateReviewItemInput {
    pub id: ReviewItemId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ReviewItemKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<ReviewItemStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<ReviewItemPriority>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_agent: Option<String>,
}

impl UpdateReviewItemInput {
    pub fn normalized_and_validated(&self) -> Result<Self> {
        let mut violations = Vec::new();
        let has_mutation = self.kind.is_some()
            || self.status.is_some()
            || self.priority.is_some()
            || self.title.is_some()
            || self.summary.is_some()
            || self.target.is_some()
            || self.source_agent.is_some();
        if !has_mutation {
            violations.push("update requires at least one mutable field".to_string());
        }

        let title = self.title.as_deref().map(|raw| {
            validate_required_single_line("title", raw, MAX_REVIEW_TITLE_CHARS, &mut violations)
        });
        let summary = self.summary.as_deref().map(|raw| {
            validate_multiline_text("summary", raw, MAX_REVIEW_SUMMARY_CHARS, &mut violations)
        });
        let target = validate_optional_target(self.target.as_deref(), true, &mut violations);
        let source_agent = self.source_agent.as_deref().map(|raw| {
            validate_required_single_line(
                "source_agent",
                raw,
                MAX_REVIEW_SOURCE_AGENT_CHARS,
                &mut violations,
            )
        });

        finish_validation(violations)?;

        Ok(Self {
            id: self.id,
            kind: self.kind,
            status: self.status,
            priority: self.priority,
            title,
            summary,
            target,
            source_agent,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolveReviewItemInput {
    pub id: ReviewItemId,
    pub status: ReviewItemStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution_note: Option<String>,
}

impl ResolveReviewItemInput {
    pub fn normalized_and_validated(&self) -> Result<Self> {
        let mut violations = Vec::new();
        if !self.status.is_terminal() {
            violations.push(format!(
                "status `{}` is not a terminal resolution status (expected approved, changes_requested, or dismissed)",
                self.status
            ));
        }

        let resolution_note = match self.resolution_note.as_deref() {
            Some(raw) => {
                let normalized = validate_multiline_text(
                    "resolution_note",
                    raw,
                    MAX_REVIEW_RESOLUTION_NOTE_CHARS,
                    &mut violations,
                );
                (!normalized.is_empty()).then_some(normalized)
            }
            None => None,
        };

        finish_validation(violations)?;

        Ok(Self {
            id: self.id,
            status: self.status,
            resolution_note,
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewInboxFilter {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<ReviewItemStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ReviewItemKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<ReviewItemPriority>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<ThreadId>,
    #[serde(default)]
    pub include_resolved: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

impl ReviewInboxFilter {
    pub fn normalized_and_validated(&self) -> Result<(Self, usize)> {
        let mut violations = Vec::new();
        let workspace_root = validate_optional_single_line(
            "workspace_root",
            self.workspace_root.as_deref(),
            MAX_REVIEW_WORKSPACE_ROOT_CHARS,
            &mut violations,
        );
        let effective_limit = match self.limit {
            None => DEFAULT_REVIEW_INBOX_LIMIT,
            Some(0) => {
                violations.push("limit must be between 1 and 200".to_string());
                DEFAULT_REVIEW_INBOX_LIMIT
            }
            Some(n) if n > MAX_REVIEW_INBOX_LIMIT => {
                violations.push(format!(
                    "limit exceeds maximum of {MAX_REVIEW_INBOX_LIMIT} (got {n})"
                ));
                MAX_REVIEW_INBOX_LIMIT
            }
            Some(n) => n,
        };

        finish_validation(violations)?;

        Ok((
            Self {
                status: self.status,
                kind: self.kind,
                priority: self.priority,
                workspace_root,
                thread_id: self.thread_id,
                include_resolved: self.include_resolved,
                limit: Some(effective_limit),
            },
            effective_limit,
        ))
    }
}

fn finish_validation(violations: Vec<String>) -> Result<()> {
    if violations.is_empty() {
        Ok(())
    } else {
        Err(CoreError::Validation(violations.join("; ")))
    }
}

fn has_disallowed_multiline_control(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() && c != '\n' && c != '\r' && c != '\t')
}

fn validate_required_single_line(
    field: &str,
    raw: &str,
    max_chars: usize,
    violations: &mut Vec<String>,
) -> String {
    if raw.chars().any(char::is_control) {
        violations.push(format!("{field} must not contain control characters"));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        violations.push(format!("{field} must not be empty"));
    } else if trimmed.chars().count() > max_chars {
        violations.push(format!(
            "{field} exceeds maximum length of {max_chars} chars"
        ));
    }
    trimmed.to_string()
}

fn validate_optional_single_line(
    field: &str,
    raw: Option<&str>,
    max_chars: usize,
    violations: &mut Vec<String>,
) -> Option<String> {
    let value = raw?;
    if value.chars().any(char::is_control) {
        violations.push(format!("{field} must not contain control characters"));
    }
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.chars().count() > max_chars {
        violations.push(format!(
            "{field} exceeds maximum length of {max_chars} chars"
        ));
    }
    Some(trimmed.to_string())
}

fn validate_multiline_text(
    field: &str,
    raw: &str,
    max_chars: usize,
    violations: &mut Vec<String>,
) -> String {
    if has_disallowed_multiline_control(raw) {
        violations.push(format!(
            "{field} must not contain NUL or unsafe control characters"
        ));
    }
    let trimmed = raw.trim();
    if trimmed.chars().count() > max_chars {
        violations.push(format!(
            "{field} exceeds maximum length of {max_chars} chars"
        ));
    }
    trimmed.to_string()
}

fn has_parent_dir_traversal(path_str: &str) -> bool {
    Path::new(path_str)
        .components()
        .any(|c| matches!(c, Component::ParentDir))
        || path_str.split(['/', '\\']).any(|seg| seg == "..")
}

fn is_uri_scheme_prefix(prefix: &str, rest: &str) -> bool {
    if prefix.contains('/') || prefix.contains('\\') {
        return false;
    }
    let starts_ascii_alpha = prefix
        .as_bytes()
        .first()
        .copied()
        .is_some_and(|b| b.is_ascii_alphabetic());
    if !starts_ascii_alpha {
        return false;
    }
    let is_windows_drive = prefix.len() == 1 && (rest.starts_with('/') || rest.starts_with('\\'));
    let is_file_line_ref =
        prefix.contains('.') && !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit());
    if is_windows_drive || is_file_line_ref {
        return false;
    }
    prefix
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

fn validate_target_uri(trimmed: &str, prefix: &str, rest: &str, violations: &mut Vec<String>) {
    let scheme_lower = prefix.to_ascii_lowercase();
    if scheme_lower != "http" && scheme_lower != "https" {
        violations.push(format!(
            "target URI scheme `{scheme_lower}:` is not allowed (only http://, https://, or file path)"
        ));
        return;
    }
    let Some(after_slashes) = rest.strip_prefix("//") else {
        violations.push("target HTTP(S) URL must start with http:// or https://".to_string());
        return;
    };
    let authority = after_slashes.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || trimmed.chars().any(char::is_whitespace) {
        violations.push("target HTTP(S) URL must have a valid host and no whitespace".to_string());
        return;
    }
    if has_parent_dir_traversal(after_slashes) {
        violations
            .push("target URL must not contain parent-directory traversal (`..`)".to_string());
    }
}

fn validate_target_file_path(trimmed: &str, violations: &mut Vec<String>) {
    if trimmed.starts_with("//") {
        violations.push("target must not be a protocol-relative URL (`//...`)".to_string());
        return;
    }
    if trimmed.starts_with("\\\\") {
        violations.push("target must not be a UNC network path (`\\\\...`)".to_string());
        return;
    }
    if has_parent_dir_traversal(trimmed) {
        violations
            .push("target path must not contain parent-directory traversal (`..`)".to_string());
    }
}

fn validate_optional_target(
    raw: Option<&str>,
    reject_empty_when_present: bool,
    violations: &mut Vec<String>,
) -> Option<String> {
    let value = raw?;
    if value.chars().any(char::is_control) {
        violations.push("target must not contain control characters, NUL, or newlines".to_string());
        return None;
    }
    let trimmed = value.trim();
    if trimmed.is_empty() {
        if reject_empty_when_present {
            violations.push("target must not be empty".to_string());
        }
        return None;
    }
    if trimmed.chars().count() > MAX_REVIEW_TARGET_CHARS {
        violations.push(format!(
            "target exceeds maximum length of {MAX_REVIEW_TARGET_CHARS} chars"
        ));
    }
    match trimmed.split_once(':') {
        Some((prefix, rest)) if is_uri_scheme_prefix(prefix, rest) => {
            validate_target_uri(trimmed, prefix, rest, violations);
        }
        _ => validate_target_file_path(trimmed, violations),
    }
    Some(trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::port::dto::EngineStreamEvent;

    #[test]
    fn review_enums_roundtrip_and_helpers() {
        for (kind, wire) in [
            (ReviewItemKind::Pr, "pr"),
            (ReviewItemKind::Artifact, "artifact"),
            (ReviewItemKind::Decision, "decision"),
            (ReviewItemKind::Blocker, "blocker"),
        ] {
            assert_eq!(kind.as_str(), wire);
            assert_eq!(kind.to_string(), wire);
            assert_eq!(wire.parse::<ReviewItemKind>().expect("parse kind"), kind);
            let json = serde_json::to_string(&kind).expect("encode kind");
            assert_eq!(json, format!("\"{wire}\""));
            assert_eq!(
                serde_json::from_str::<ReviewItemKind>(&json).expect("decode kind"),
                kind
            );
        }
        assert!("invalid".parse::<ReviewItemKind>().is_err());

        for (status, wire, terminal) in [
            (ReviewItemStatus::Pending, "pending", false),
            (ReviewItemStatus::InReview, "in_review", false),
            (ReviewItemStatus::Approved, "approved", true),
            (
                ReviewItemStatus::ChangesRequested,
                "changes_requested",
                true,
            ),
            (ReviewItemStatus::Dismissed, "dismissed", true),
        ] {
            assert_eq!(status.as_str(), wire);
            assert_eq!(status.to_string(), wire);
            assert_eq!(status.is_terminal(), terminal);
            assert_eq!(
                wire.parse::<ReviewItemStatus>().expect("parse status"),
                status
            );
            let json = serde_json::to_string(&status).expect("encode status");
            assert_eq!(json, format!("\"{wire}\""));
            assert_eq!(
                serde_json::from_str::<ReviewItemStatus>(&json).expect("decode status"),
                status
            );
        }
        assert!("unknown".parse::<ReviewItemStatus>().is_err());

        for (priority, wire, rank) in [
            (ReviewItemPriority::Critical, "critical", 0),
            (ReviewItemPriority::High, "high", 1),
            (ReviewItemPriority::Normal, "normal", 2),
            (ReviewItemPriority::Low, "low", 3),
        ] {
            assert_eq!(priority.as_str(), wire);
            assert_eq!(priority.to_string(), wire);
            assert_eq!(priority.sort_rank(), rank);
            assert_eq!(
                wire.parse::<ReviewItemPriority>().expect("parse priority"),
                priority
            );
            let json = serde_json::to_string(&priority).expect("encode priority");
            assert_eq!(json, format!("\"{wire}\""));
            assert_eq!(
                serde_json::from_str::<ReviewItemPriority>(&json).expect("decode priority"),
                priority
            );
        }
        assert!("urgent".parse::<ReviewItemPriority>().is_err());
    }

    #[test]
    fn upsert_validation_accepts_valid_urls_and_file_paths() {
        for target in [
            "https://github.com/rira/grein/pull/42",
            "http://localhost:8080/report",
            "crates/grein-core/src/lib.rs",
            "/home/richard/projects/grein/README.md",
            "src/main.rs:42",
            "Cargo.toml:12",
        ] {
            let input = UpsertReviewItemInput {
                kind: ReviewItemKind::Pr,
                title: "  Review PR #42  ".to_string(),
                summary: "Line 1\nLine 2\tindented".to_string(),
                priority: ReviewItemPriority::High,
                target: Some(format!("  {target}  ")),
                dedupe_key: Some("  pr:rira/grein#42  ".to_string()),
                workspace_root: Some("  /repo  ".to_string()),
                thread_id: None,
                source_agent: Some("  claude  ".to_string()),
            };
            let normalized = input.normalized_and_validated().expect("valid input");
            assert_eq!(normalized.title, "Review PR #42");
            assert_eq!(normalized.target.as_deref(), Some(target));
            assert_eq!(normalized.dedupe_key.as_deref(), Some("pr:rira/grein#42"));
            assert_eq!(normalized.workspace_root.as_deref(), Some("/repo"));
            assert_eq!(normalized.source_agent.as_deref(), Some("claude"));
        }
    }

    #[test]
    fn upsert_validation_rejects_unsafe_target_schemes_traversal_and_control_chars() {
        for bad_target in [
            "javascript:alert(1)",
            "JaVaScRiPt:alert(1)",
            "data:text/html,<script>alert(1)</script>",
            "file:///etc/passwd",
            "vbscript:msgbox(1)",
            "https://",
            "https://example.com/has space",
            "http:relative",
            "https://example.com/a/../secret",
            "//evil.example.com/payload",
            "\\\\fileserver\\share\\secret.txt",
            "../etc/passwd",
            "crates/../../etc/passwd",
            "crates\\..\\secret.rs",
            "..",
            "crates/lib.rs\nrm -rf /",
            "crates/lib.rs\0hidden",
            "crates/lib.rs\x1b[31m",
        ] {
            let input = UpsertReviewItemInput {
                kind: ReviewItemKind::Artifact,
                title: "Check target".to_string(),
                summary: String::new(),
                priority: ReviewItemPriority::Normal,
                target: Some(bad_target.to_string()),
                dedupe_key: None,
                workspace_root: None,
                thread_id: None,
                source_agent: None,
            };
            let err = input
                .normalized_and_validated()
                .expect_err("unsafe target must fail");
            assert!(
                matches!(err, CoreError::Validation(ref msg) if msg.contains("target")),
                "expected target validation error for `{bad_target}`, got: {err}"
            );
        }
    }

    #[test]
    fn update_validation_rejects_empty_and_whitespace_only_optional_fields() {
        let noop = UpdateReviewItemInput {
            id: ReviewItemId::new_v7(),
            kind: None,
            status: None,
            priority: None,
            title: None,
            summary: None,
            target: None,
            source_agent: None,
        };
        assert!(noop.normalized_and_validated().is_err());

        let blank_target = UpdateReviewItemInput {
            id: ReviewItemId::new_v7(),
            kind: None,
            status: None,
            priority: None,
            title: None,
            summary: None,
            target: Some("   ".to_string()),
            source_agent: None,
        };
        let err_target = blank_target
            .normalized_and_validated()
            .expect_err("whitespace-only target must fail");
        assert!(err_target.to_string().contains("target"));

        let blank_agent = UpdateReviewItemInput {
            id: ReviewItemId::new_v7(),
            kind: None,
            status: None,
            priority: None,
            title: None,
            summary: None,
            target: None,
            source_agent: Some("   ".to_string()),
        };
        let err_agent = blank_agent
            .normalized_and_validated()
            .expect_err("whitespace-only source_agent must fail");
        assert!(err_agent.to_string().contains("source_agent"));
    }

    #[test]
    fn upsert_validation_accumulates_empty_and_overflow_field_violations() {
        let input = UpsertReviewItemInput {
            kind: ReviewItemKind::Decision,
            title: "   ".to_string(),
            summary: "s".repeat(MAX_REVIEW_SUMMARY_CHARS + 1),
            priority: ReviewItemPriority::Normal,
            target: Some("a".repeat(MAX_REVIEW_TARGET_CHARS + 1)),
            dedupe_key: Some("k".repeat(MAX_REVIEW_DEDUPE_KEY_CHARS + 1)),
            workspace_root: None,
            thread_id: None,
            source_agent: Some("x".repeat(MAX_REVIEW_SOURCE_AGENT_CHARS + 1)),
        };

        let err = input
            .normalized_and_validated()
            .expect_err("invalid fields must fail");
        let msg = err.to_string();
        assert!(msg.contains("title"), "missing title violation: {msg}");
        assert!(msg.contains("summary"), "missing summary violation: {msg}");
        assert!(msg.contains("target"), "missing target violation: {msg}");
        assert!(
            msg.contains("dedupe_key"),
            "missing dedupe_key violation: {msg}"
        );
        assert!(
            msg.contains("source_agent"),
            "missing source_agent violation: {msg}"
        );
    }

    #[test]
    fn resolve_validation_rejects_non_terminal_status_and_oversized_note() {
        let input = ResolveReviewItemInput {
            id: ReviewItemId::new_v7(),
            status: ReviewItemStatus::InReview,
            resolution_note: Some("n".repeat(MAX_REVIEW_RESOLUTION_NOTE_CHARS + 1)),
        };

        let err = input
            .normalized_and_validated()
            .expect_err("non-terminal resolve must fail");
        let msg = err.to_string();
        assert!(msg.contains("terminal"), "missing terminal error: {msg}");
        assert!(
            msg.contains("resolution_note"),
            "missing resolution_note error: {msg}"
        );
    }

    #[test]
    fn filter_validation_enforces_default_and_bounded_limits() {
        let (_, default_limit) = ReviewInboxFilter::default()
            .normalized_and_validated()
            .expect("default filter");
        assert_eq!(default_limit, DEFAULT_REVIEW_INBOX_LIMIT);

        let (_, max_limit) = ReviewInboxFilter {
            limit: Some(MAX_REVIEW_INBOX_LIMIT),
            ..Default::default()
        }
        .normalized_and_validated()
        .expect("max limit");
        assert_eq!(max_limit, MAX_REVIEW_INBOX_LIMIT);

        assert!(ReviewInboxFilter {
            limit: Some(0),
            ..Default::default()
        }
        .normalized_and_validated()
        .is_err());

        assert!(ReviewInboxFilter {
            limit: Some(MAX_REVIEW_INBOX_LIMIT + 1),
            ..Default::default()
        }
        .normalized_and_validated()
        .is_err());
    }

    #[test]
    fn review_stream_events_roundtrip_serde() {
        let item = ReviewItem {
            id: ReviewItemId::new_v7(),
            kind: ReviewItemKind::Blocker,
            status: ReviewItemStatus::Pending,
            priority: ReviewItemPriority::Critical,
            title: "Need schema sign-off".to_string(),
            summary: "Blocked on migration review".to_string(),
            target: Some("https://github.com/rira/grein/pull/1".to_string()),
            dedupe_key: Some("blocker:schema".to_string()),
            workspace_root: Some("/repo".to_string()),
            thread_id: Some(ThreadId::new_v7()),
            source_agent: Some("claude".to_string()),
            resolution_note: None,
            created_at_ms: 1_700_000_000_000,
            updated_at_ms: 1_700_000_000_000,
            resolved_at_ms: None,
        };

        let updated = EngineStreamEvent::ReviewItemUpdated {
            item: Box::new(item.clone()),
        };
        let encoded = serde_json::to_string(&updated).expect("encode updated");
        let decoded: EngineStreamEvent = serde_json::from_str(&encoded).expect("decode updated");
        assert_eq!(decoded, updated);

        let removed = EngineStreamEvent::ReviewItemRemoved { item_id: item.id };
        let encoded_removed = serde_json::to_string(&removed).expect("encode removed");
        let decoded_removed: EngineStreamEvent =
            serde_json::from_str(&encoded_removed).expect("decode removed");
        assert_eq!(decoded_removed, removed);
    }
}
