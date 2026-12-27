use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::CoreError;
use crate::model::{NodeId, RaceId, ThreadId};

use super::events::LiveThreadPhase;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RaceStatus {
    #[default]
    Running,
    Ready,
    Resolved,
    Cancelled,
    Failed,
}

impl RaceStatus {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Ready => "ready",
            Self::Resolved => "resolved",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
        }
    }

    pub const fn is_terminal(&self) -> bool {
        matches!(self, Self::Resolved | Self::Cancelled | Self::Failed)
    }
}

impl fmt::Display for RaceStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for RaceStatus {
    type Err = CoreError;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s {
            "running" => Ok(Self::Running),
            "ready" => Ok(Self::Ready),
            "resolved" => Ok(Self::Resolved),
            "cancelled" => Ok(Self::Cancelled),
            "failed" => Ok(Self::Failed),
            other => Err(CoreError::Validation(format!(
                "Unknown race status: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RacerStatus {
    #[default]
    Pending,
    Running,
    WaitingPermission,
    Completed,
    Failed,
    Cancelled,
    Adopted,
    Applied,
    Kept,
    Discarded,
}

impl RacerStatus {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::WaitingPermission => "waiting_permission",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Adopted => "adopted",
            Self::Applied => "applied",
            Self::Kept => "kept",
            Self::Discarded => "discarded",
        }
    }

    pub const fn is_active(&self) -> bool {
        matches!(
            self,
            Self::Pending | Self::Running | Self::WaitingPermission
        )
    }

    pub const fn is_finished(&self) -> bool {
        !self.is_active()
    }
}

impl fmt::Display for RacerStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for RacerStatus {
    type Err = CoreError;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s {
            "pending" => Ok(Self::Pending),
            "running" => Ok(Self::Running),
            "waiting_permission" => Ok(Self::WaitingPermission),
            "completed" => Ok(Self::Completed),
            "failed" => Ok(Self::Failed),
            "cancelled" => Ok(Self::Cancelled),
            "adopted" => Ok(Self::Adopted),
            "applied" => Ok(Self::Applied),
            "kept" => Ok(Self::Kept),
            "discarded" => Ok(Self::Discarded),
            other => Err(CoreError::Validation(format!(
                "Unknown racer status: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RaceResolutionMode {
    Adopt,
    Apply,
    Keep,
    Discard,
}

impl RaceResolutionMode {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Adopt => "adopt",
            Self::Apply => "apply",
            Self::Keep => "keep",
            Self::Discard => "discard",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "adopt" => Some(Self::Adopt),
            "apply" => Some(Self::Apply),
            "keep" => Some(Self::Keep),
            "discard" => Some(Self::Discard),
            _ => None,
        }
    }
}

impl fmt::Display for RaceResolutionMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for RaceResolutionMode {
    type Err = CoreError;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s {
            "adopt" => Ok(Self::Adopt),
            "apply" => Ok(Self::Apply),
            "keep" => Ok(Self::Keep),
            "discard" => Ok(Self::Discard),
            other => Err(CoreError::Validation(format!(
                "Unknown race resolution mode: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RacerSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_override: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort_override: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartRaceRequest {
    pub parent_thread_id: ThreadId,
    pub prompt: String,
    #[serde(default)]
    pub racers: Vec<RacerSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RaceApplyPreflight {
    Clean,
    Conflicts {
        #[serde(default)]
        files: Vec<String>,
    },
    DirtyTarget {
        #[serde(default)]
        dirty_files: usize,
    },
    Unsupported {
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RacerSnapshot {
    pub slot: u8,
    pub thread_id: ThreadId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_override: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort_override: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_name: Option<String>,
    pub status: RacerStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_phase: Option<LiveThreadPhase>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elapsed_ms: Option<u64>,
    #[serde(default)]
    pub files_changed: usize,
    #[serde(default)]
    pub insertions: usize,
    #[serde(default)]
    pub deletions: usize,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preflight: Option<RaceApplyPreflight>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RaceSnapshot {
    pub id: RaceId,
    pub parent_thread_id: ThreadId,
    pub fork_node_id: NodeId,
    pub prompt: String,
    pub workspace_root: String,
    pub base_cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_branch: Option<String>,
    #[serde(default)]
    pub base_dirty: bool,
    pub status: RaceStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub winner_thread_id: Option<ThreadId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution_mode: Option<RaceResolutionMode>,
    pub created_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at_ms: Option<i64>,
    #[serde(default)]
    pub racers: Vec<RacerSnapshot>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolveRaceWinnerRequest {
    pub race_id: RaceId,
    pub winner_thread_id: ThreadId,
    pub mode: RaceResolutionMode,
    #[serde(default)]
    pub allow_dirty_target: bool,
    #[serde(default)]
    pub prune_losers: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolveRaceWinnerResult {
    pub race: RaceSnapshot,
    #[serde(default)]
    pub files_changed: usize,
    #[serde(default)]
    pub conflicting_files: Vec<String>,
    pub summary: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::port::dto::EngineStreamEvent;

    #[test]
    fn race_enums_roundtrip_and_helpers() {
        for (status, wire, terminal) in [
            (RaceStatus::Running, "running", false),
            (RaceStatus::Ready, "ready", false),
            (RaceStatus::Resolved, "resolved", true),
            (RaceStatus::Cancelled, "cancelled", true),
            (RaceStatus::Failed, "failed", true),
        ] {
            assert_eq!(status.as_str(), wire);
            assert_eq!(status.to_string(), wire);
            assert_eq!(status.is_terminal(), terminal);
            assert_eq!(
                wire.parse::<RaceStatus>().expect("parse race status"),
                status
            );
            let json = serde_json::to_string(&status).expect("serialize");
            assert_eq!(json, format!("\"{wire}\""));
            assert_eq!(
                serde_json::from_str::<RaceStatus>(&json).expect("decode"),
                status
            );
        }

        for (status, wire, active) in [
            (RacerStatus::Pending, "pending", true),
            (RacerStatus::Running, "running", true),
            (RacerStatus::WaitingPermission, "waiting_permission", true),
            (RacerStatus::Completed, "completed", false),
            (RacerStatus::Failed, "failed", false),
            (RacerStatus::Cancelled, "cancelled", false),
            (RacerStatus::Adopted, "adopted", false),
            (RacerStatus::Applied, "applied", false),
            (RacerStatus::Kept, "kept", false),
            (RacerStatus::Discarded, "discarded", false),
        ] {
            assert_eq!(status.as_str(), wire);
            assert_eq!(status.to_string(), wire);
            assert_eq!(status.is_active(), active);
            assert_eq!(status.is_finished(), !active);
            assert_eq!(
                wire.parse::<RacerStatus>().expect("parse racer status"),
                status
            );
            let json = serde_json::to_string(&status).expect("serialize");
            assert_eq!(json, format!("\"{wire}\""));
            assert_eq!(
                serde_json::from_str::<RacerStatus>(&json).expect("decode"),
                status
            );
        }

        for (mode, wire) in [
            (RaceResolutionMode::Adopt, "adopt"),
            (RaceResolutionMode::Apply, "apply"),
            (RaceResolutionMode::Keep, "keep"),
            (RaceResolutionMode::Discard, "discard"),
        ] {
            assert_eq!(mode.as_str(), wire);
            assert_eq!(mode.to_string(), wire);
            assert_eq!(
                RaceResolutionMode::from_str_lossy(&format!(" {} ", wire.to_uppercase())),
                Some(mode)
            );
            assert_eq!(
                wire.parse::<RaceResolutionMode>().expect("parse mode"),
                mode
            );
        }
        assert_eq!(RaceResolutionMode::from_str_lossy("unknown"), None);
    }

    #[test]
    fn race_snapshot_and_event_serde_roundtrip() {
        let racer_id = ThreadId::new_v7();
        let race = RaceSnapshot {
            id: RaceId::new_v7(),
            parent_thread_id: ThreadId::new_v7(),
            fork_node_id: NodeId::new_v7(),
            prompt: "Compare approaches".to_string(),
            workspace_root: "/repo".to_string(),
            base_cwd: "/repo".to_string(),
            base_ref: Some("abc123".to_string()),
            base_branch: Some("main".to_string()),
            base_dirty: false,
            status: RaceStatus::Ready,
            winner_thread_id: Some(racer_id),
            resolution_mode: Some(RaceResolutionMode::Apply),
            created_at_ms: 1_700_000_000_000,
            resolved_at_ms: Some(1_700_000_005_000),
            racers: vec![RacerSnapshot {
                slot: 0,
                thread_id: racer_id,
                provider_id: Some("claude".to_string()),
                model_override: Some("sonnet".to_string()),
                effort_override: Some("high".to_string()),
                label: Some("A".to_string()),
                worktree_path: Some("/wt/a".to_string()),
                branch_name: Some("race/a".to_string()),
                status: RacerStatus::Completed,
                live_phase: Some(LiveThreadPhase::RunningTools {
                    primary_name: "bash".to_string(),
                    summary: Some("cargo test".to_string()),
                    extra_count: 1,
                    live_status: None,
                    elapsed_s: 12,
                }),
                started_at_ms: Some(1_700_000_000_100),
                ended_at_ms: Some(1_700_000_004_100),
                elapsed_ms: Some(4_000),
                files_changed: 2,
                insertions: 30,
                deletions: 5,
                input_tokens: 1_000,
                output_tokens: 450,
                preflight: Some(RaceApplyPreflight::Conflicts {
                    files: vec!["src/lib.rs".to_string()],
                }),
                error: None,
            }],
        };

        let event = EngineStreamEvent::RaceUpdated {
            race: Box::new(race.clone()),
        };
        let encoded = serde_json::to_string(&event).expect("encode RaceUpdated");
        let decoded: EngineStreamEvent =
            serde_json::from_str(&encoded).expect("decode RaceUpdated");
        assert_eq!(decoded, event);
    }
}
