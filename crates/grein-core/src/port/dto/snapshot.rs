use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::CoreError;
use crate::model::{NodeId, SnapshotId, ThreadId};

pub const DEFAULT_MAX_SNAPSHOTS_PER_THREAD: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotTrigger {
    #[default]
    TurnStart,
    PreEdit,
    Manual,
    PreRestore,
    RaceFork,
}

impl SnapshotTrigger {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::TurnStart => "turn_start",
            Self::PreEdit => "pre_edit",
            Self::Manual => "manual",
            Self::PreRestore => "pre_restore",
            Self::RaceFork => "race_fork",
        }
    }
}

impl fmt::Display for SnapshotTrigger {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for SnapshotTrigger {
    type Err = CoreError;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s {
            "turn_start" => Ok(Self::TurnStart),
            "pre_edit" => Ok(Self::PreEdit),
            "manual" => Ok(Self::Manual),
            "pre_restore" => Ok(Self::PreRestore),
            "race_fork" => Ok(Self::RaceFork),
            other => Err(CoreError::Validation(format!(
                "Unknown snapshot trigger: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotBackend {
    #[default]
    GitTree,
    ShadowCopy,
}

impl SnapshotBackend {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::GitTree => "git_tree",
            Self::ShadowCopy => "shadow_copy",
        }
    }
}

impl fmt::Display for SnapshotBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for SnapshotBackend {
    type Err = CoreError;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s {
            "git_tree" => Ok(Self::GitTree),
            "shadow_copy" => Ok(Self::ShadowCopy),
            other => Err(CoreError::Validation(format!(
                "Unknown snapshot backend: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSnapshot {
    pub id: SnapshotId,
    pub thread_id: ThreadId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<NodeId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    pub trigger: SnapshotTrigger,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub workspace_root: String,
    pub worktree_path: String,
    pub backend: SnapshotBackend,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_oid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree_oid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_head_oid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow_path: Option<String>,
    #[serde(default)]
    pub files_changed: usize,
    #[serde(default)]
    pub insertions: usize,
    #[serde(default)]
    pub deletions: usize,
    #[serde(default)]
    pub pinned: bool,
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotDiffSummary {
    pub snapshot_id: SnapshotId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compare_to_snapshot_id: Option<SnapshotId>,
    #[serde(default)]
    pub files_changed: usize,
    #[serde(default)]
    pub insertions: usize,
    #[serde(default)]
    pub deletions: usize,
    pub diff_text: String,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateSnapshotRequest {
    pub thread_id: ThreadId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default)]
    pub pinned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RewindAndForkRequest {
    pub snapshot_id: SnapshotId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RewindAndForkResult {
    pub snapshot: WorkspaceSnapshot,
    pub thread_id: ThreadId,
    pub title: String,
    pub worktree_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoreSnapshotRequest {
    pub snapshot_id: SnapshotId,
    #[serde(default)]
    pub restore_conversation: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoreSnapshotResult {
    pub snapshot: WorkspaceSnapshot,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub safety_snapshot: Option<WorkspaceSnapshot>,
    #[serde(default)]
    pub files_restored: usize,
    #[serde(default)]
    pub files_removed: usize,
    #[serde(default)]
    pub conversation_restored: bool,
    pub summary: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::port::dto::EngineStreamEvent;

    #[test]
    fn snapshot_enums_roundtrip_and_helpers() {
        for (trigger, wire) in [
            (SnapshotTrigger::TurnStart, "turn_start"),
            (SnapshotTrigger::PreEdit, "pre_edit"),
            (SnapshotTrigger::Manual, "manual"),
            (SnapshotTrigger::PreRestore, "pre_restore"),
            (SnapshotTrigger::RaceFork, "race_fork"),
        ] {
            assert_eq!(trigger.as_str(), wire);
            assert_eq!(trigger.to_string(), wire);
            assert_eq!(
                wire.parse::<SnapshotTrigger>()
                    .expect("parse snapshot trigger"),
                trigger
            );
            let json = serde_json::to_string(&trigger).expect("serialize trigger");
            assert_eq!(json, format!("\"{wire}\""));
            assert_eq!(
                serde_json::from_str::<SnapshotTrigger>(&json).expect("decode trigger"),
                trigger
            );
        }
        assert!("unknown_trigger".parse::<SnapshotTrigger>().is_err());

        for (backend, wire) in [
            (SnapshotBackend::GitTree, "git_tree"),
            (SnapshotBackend::ShadowCopy, "shadow_copy"),
        ] {
            assert_eq!(backend.as_str(), wire);
            assert_eq!(backend.to_string(), wire);
            assert_eq!(
                wire.parse::<SnapshotBackend>()
                    .expect("parse snapshot backend"),
                backend
            );
            let json = serde_json::to_string(&backend).expect("serialize backend");
            assert_eq!(json, format!("\"{wire}\""));
            assert_eq!(
                serde_json::from_str::<SnapshotBackend>(&json).expect("decode backend"),
                backend
            );
        }
        assert!("unknown_backend".parse::<SnapshotBackend>().is_err());
    }

    #[test]
    fn snapshot_dtos_and_events_serde_roundtrip() {
        let snapshot_id = SnapshotId::new_v7();
        let thread_id = ThreadId::new_v7();
        let snapshot = WorkspaceSnapshot {
            id: snapshot_id,
            thread_id,
            node_id: Some(NodeId::new_v7()),
            turn_id: Some("turn-1".to_string()),
            tool_call_id: Some("call-1".to_string()),
            tool_name: Some("write_file".to_string()),
            trigger: SnapshotTrigger::PreEdit,
            label: Some("Before edit".to_string()),
            workspace_root: "/repo".to_string(),
            worktree_path: "/repo".to_string(),
            backend: SnapshotBackend::GitTree,
            git_ref: Some("refs/grein/snapshots/1".to_string()),
            commit_oid: Some("abc123".to_string()),
            tree_oid: Some("def456".to_string()),
            base_head_oid: Some("000111".to_string()),
            base_branch: Some("main".to_string()),
            shadow_path: None,
            files_changed: 3,
            insertions: 25,
            deletions: 4,
            pinned: true,
            created_at_ms: 1_700_000_000_000,
        };

        let created = EngineStreamEvent::SnapshotCreated {
            snapshot: Box::new(snapshot.clone()),
        };
        let created_json = serde_json::to_string(&created).expect("encode SnapshotCreated");
        let created_decoded: EngineStreamEvent =
            serde_json::from_str(&created_json).expect("decode SnapshotCreated");
        assert_eq!(created_decoded, created);

        let pruned = EngineStreamEvent::SnapshotPruned {
            thread_id: thread_id.to_string(),
            snapshot_ids: vec![snapshot_id],
        };
        let pruned_json = serde_json::to_string(&pruned).expect("encode SnapshotPruned");
        let pruned_decoded: EngineStreamEvent =
            serde_json::from_str(&pruned_json).expect("decode SnapshotPruned");
        assert_eq!(pruned_decoded, pruned);

        let restore_req = RestoreSnapshotRequest {
            snapshot_id,
            restore_conversation: true,
        };
        let restore_res = RestoreSnapshotResult {
            snapshot: snapshot.clone(),
            safety_snapshot: Some(snapshot.clone()),
            files_restored: 2,
            files_removed: 1,
            conversation_restored: true,
            summary: "Restored 2 files".to_string(),
        };
        assert_eq!(
            serde_json::from_str::<RestoreSnapshotRequest>(
                &serde_json::to_string(&restore_req).expect("encode req")
            )
            .expect("decode req"),
            restore_req
        );
        assert_eq!(
            serde_json::from_str::<RestoreSnapshotResult>(
                &serde_json::to_string(&restore_res).expect("encode res")
            )
            .expect("decode res"),
            restore_res
        );

        let diff = SnapshotDiffSummary {
            snapshot_id,
            compare_to_snapshot_id: None,
            files_changed: 1,
            insertions: 5,
            deletions: 2,
            diff_text: "+line\n-old".to_string(),
            truncated: false,
        };
        assert_eq!(
            serde_json::from_str::<SnapshotDiffSummary>(
                &serde_json::to_string(&diff).expect("encode diff")
            )
            .expect("decode diff"),
            diff
        );

        let create_req = CreateSnapshotRequest {
            thread_id,
            label: Some("checkpoint".to_string()),
            pinned: true,
        };
        assert_eq!(
            serde_json::from_str::<CreateSnapshotRequest>(
                &serde_json::to_string(&create_req).expect("encode create_req")
            )
            .expect("decode create_req"),
            create_req
        );

        let fork_req = RewindAndForkRequest {
            snapshot_id,
            title: Some("Forked".to_string()),
        };
        let fork_res = RewindAndForkResult {
            snapshot,
            thread_id: ThreadId::new_v7(),
            title: "Forked".to_string(),
            worktree_path: "/wt/forked".to_string(),
            branch_name: Some("fork/1".to_string()),
        };
        assert_eq!(
            serde_json::from_str::<RewindAndForkRequest>(
                &serde_json::to_string(&fork_req).expect("encode fork_req")
            )
            .expect("decode fork_req"),
            fork_req
        );
        assert_eq!(
            serde_json::from_str::<RewindAndForkResult>(
                &serde_json::to_string(&fork_res).expect("encode fork_res")
            )
            .expect("decode fork_res"),
            fork_res
        );
    }
}
