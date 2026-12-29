use std::collections::{BTreeMap, HashMap};

use grein_core::model::{ReviewItemId, ThreadId};
use grein_core::port::dto::{
    AgentProviderInfo, ResolveReviewItemInput, ReviewInboxFilter, ReviewItem, ReviewItemKind,
    ReviewItemPriority, ReviewItemStatus, SubagentSnapshot, ThreadMeta, UpdateReviewItemInput,
    UpsertReviewItemInput,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::engine::{EngineError, GreinEngine, ThreadSummary};

use super::McpDefaultContext;

pub const ALLOWED_TOOLS: &[&str] = &[
    "tower_upsert_review",
    "tower_update_review",
    "tower_resolve_review",
    "tower_list_inbox",
    "tower_fleet_status",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReviewPriorityCounts {
    pub critical: usize,
    pub high: usize,
    pub normal: usize,
    pub low: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReviewInboxCounts {
    pub total: usize,
    pub open: usize,
    pub pending: usize,
    pub in_review: usize,
    pub approved: usize,
    pub changes_requested: usize,
    pub dismissed: usize,
    pub open_by_priority: ReviewPriorityCounts,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FleetWorkspaceSummary {
    pub workspace_root: String,
    pub thread_count: usize,
    pub active_thread_count: usize,
    pub open_review_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FleetThreadSnapshot {
    pub thread_id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_name: Option<String>,
    pub kind: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<String>,
    pub merged: bool,
    pub subagent_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FleetAgentSnapshot {
    pub id: String,
    pub display_name: String,
    pub kind: String,
    pub available: bool,
    pub is_default: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FleetStatusSnapshot {
    pub workspaces: Vec<FleetWorkspaceSummary>,
    pub threads: Vec<FleetThreadSnapshot>,
    pub agents: Vec<FleetAgentSnapshot>,
    pub review_inbox: ReviewInboxCounts,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct UpsertReviewToolArgs {
    kind: ReviewItemKind,
    title: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    priority: ReviewItemPriority,
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    dedupe_key: Option<String>,
    #[serde(default)]
    workspace_root: Option<String>,
    #[serde(default)]
    thread_id: Option<ThreadId>,
    #[serde(default)]
    source_agent: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateReviewToolArgs {
    id: ReviewItemId,
    #[serde(default)]
    kind: Option<ReviewItemKind>,
    #[serde(default)]
    status: Option<ReviewItemStatus>,
    #[serde(default)]
    priority: Option<ReviewItemPriority>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    source_agent: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ResolveReviewToolArgs {
    id: ReviewItemId,
    status: ReviewItemStatus,
    #[serde(default)]
    resolution_note: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct ListInboxToolArgs {
    #[serde(default)]
    status: Option<ReviewItemStatus>,
    #[serde(default)]
    kind: Option<ReviewItemKind>,
    #[serde(default)]
    priority: Option<ReviewItemPriority>,
    #[serde(default)]
    workspace_root: Option<String>,
    #[serde(default)]
    thread_id: Option<ThreadId>,
    #[serde(default)]
    include_resolved: bool,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct FleetStatusArgs {
    #[serde(default)]
    workspace_root: Option<String>,
}

pub(crate) fn compute_review_counts(items: &[ReviewItem]) -> ReviewInboxCounts {
    let mut pending = 0usize;
    let mut in_review = 0usize;
    let mut approved = 0usize;
    let mut changes_requested = 0usize;
    let mut dismissed = 0usize;
    let mut critical = 0usize;
    let mut high = 0usize;
    let mut normal = 0usize;
    let mut low = 0usize;

    for item in items {
        match item.status {
            ReviewItemStatus::Pending => pending += 1,
            ReviewItemStatus::InReview => in_review += 1,
            ReviewItemStatus::Approved => approved += 1,
            ReviewItemStatus::ChangesRequested => changes_requested += 1,
            ReviewItemStatus::Dismissed => dismissed += 1,
        }
        if !item.status.is_terminal() {
            match item.priority {
                ReviewItemPriority::Critical => critical += 1,
                ReviewItemPriority::High => high += 1,
                ReviewItemPriority::Normal => normal += 1,
                ReviewItemPriority::Low => low += 1,
            }
        }
    }

    ReviewInboxCounts {
        total: items.len(),
        open: pending + in_review,
        pending,
        in_review,
        approved,
        changes_requested,
        dismissed,
        open_by_priority: ReviewPriorityCounts {
            critical,
            high,
            normal,
            low,
        },
    }
}

pub(crate) async fn build_fleet_status(
    engine: &dyn GreinEngine,
    workspace_filter: Option<&str>,
) -> Result<FleetStatusSnapshot, EngineError> {
    let normalized_filter = workspace_filter
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let threads = engine.list_threads().await?;
    let meta_list = engine.thread_metadata().await.unwrap_or_default();
    let providers = engine.list_agent_providers().await.unwrap_or_default();
    let subagents = engine.list_subagents().await.unwrap_or_default();
    let review_items = engine
        .list_review_items(ReviewInboxFilter {
            workspace_root: normalized_filter.clone(),
            include_resolved: true,
            limit: Some(grein_core::MAX_REVIEW_INBOX_LIMIT),
            ..Default::default()
        })
        .await?;

    Ok(assemble_fleet_snapshot(
        threads,
        meta_list,
        providers,
        &subagents,
        &review_items,
        normalized_filter.as_deref(),
    ))
}

#[derive(Default)]
struct WorkspaceCounts {
    thread_count: usize,
    active_thread_count: usize,
    open_review_count: usize,
}

fn collect_fleet_threads_and_workspaces(
    threads: Vec<ThreadSummary>,
    meta_by_id: &BTreeMap<String, ThreadMeta>,
    subagents: &HashMap<String, Vec<SubagentSnapshot>>,
    workspace_filter: Option<&str>,
) -> (Vec<FleetThreadSnapshot>, BTreeMap<String, WorkspaceCounts>) {
    let mut workspace_acc: BTreeMap<String, WorkspaceCounts> = BTreeMap::new();
    let mut fleet_threads = Vec::new();

    for t in threads {
        let meta = meta_by_id.get(&t.thread_id);
        let ws_root = meta
            .and_then(|m| m.workspace_root.clone().or_else(|| m.cwd.clone()))
            .filter(|s| !s.trim().is_empty());

        if let Some(filter_ws) = workspace_filter {
            if ws_root.as_deref() != Some(filter_ws) {
                continue;
            }
        }

        let is_active = !matches!(t.status, grein_core::model::ThreadStatus::Idle);
        if let Some(ref root) = ws_root {
            let entry = workspace_acc.entry(root.clone()).or_default();
            entry.thread_count += 1;
            if is_active {
                entry.active_thread_count += 1;
            }
        }

        fleet_threads.push(FleetThreadSnapshot {
            subagent_count: subagents.get(&t.thread_id).map_or(0, Vec::len),
            thread_id: t.thread_id,
            title: t.title,
            custom_name: t.custom_name,
            kind: meta.map_or_else(|| "agent".to_string(), |m| m.kind.as_str().to_string()),
            status: t.status.as_str().to_string(),
            workspace_root: ws_root,
            agent_provider: t.agent_provider,
            profile_id: t.profile_id,
            merged: t.merged,
        });
    }
    (fleet_threads, workspace_acc)
}

fn tally_open_reviews_by_workspace(
    workspace_acc: &mut BTreeMap<String, WorkspaceCounts>,
    review_items: &[ReviewItem],
) {
    for item in review_items {
        if !item.status.is_terminal() {
            if let Some(ref root) = item.workspace_root {
                let entry = workspace_acc.entry(root.clone()).or_default();
                entry.open_review_count += 1;
            }
        }
    }
}

fn assemble_fleet_snapshot(
    threads: Vec<ThreadSummary>,
    meta_list: Vec<ThreadMeta>,
    providers: Vec<AgentProviderInfo>,
    subagents: &HashMap<String, Vec<SubagentSnapshot>>,
    review_items: &[ReviewItem],
    workspace_filter: Option<&str>,
) -> FleetStatusSnapshot {
    let meta_by_id: BTreeMap<String, ThreadMeta> = meta_list
        .into_iter()
        .map(|m| (m.thread_id.clone(), m))
        .collect();
    let (fleet_threads, mut workspace_acc) =
        collect_fleet_threads_and_workspaces(threads, &meta_by_id, subagents, workspace_filter);
    tally_open_reviews_by_workspace(&mut workspace_acc, review_items);

    let workspaces = workspace_acc
        .into_iter()
        .map(|(workspace_root, counts)| FleetWorkspaceSummary {
            workspace_root,
            thread_count: counts.thread_count,
            active_thread_count: counts.active_thread_count,
            open_review_count: counts.open_review_count,
        })
        .collect();

    let agents = providers
        .into_iter()
        .map(|p| FleetAgentSnapshot {
            id: p.id,
            display_name: p.display_name,
            kind: p.kind,
            available: p.available,
            is_default: p.is_default,
        })
        .collect();

    FleetStatusSnapshot {
        workspaces,
        threads: fleet_threads,
        agents,
        review_inbox: compute_review_counts(review_items),
    }
}

fn schema_upsert_review() -> Value {
    json!({
        "name": "tower_upsert_review",
        "description": "Create or idempotently update (by dedupe_key) a PR, artifact, decision, or blocker review item in the grein Control Tower inbox.",
        "inputSchema": {
            "type": "object",
            "additionalProperties": false,
            "required": ["kind", "title"],
            "properties": {
                "kind": { "type": "string", "enum": ["pr", "artifact", "decision", "blocker"] },
                "title": { "type": "string", "minLength": 1, "maxLength": 200 },
                "summary": { "type": "string", "maxLength": 4000 },
                "priority": { "type": "string", "enum": ["critical", "high", "normal", "low"] },
                "target": { "type": "string", "maxLength": 2048 },
                "dedupe_key": { "type": "string", "maxLength": 256 },
                "workspace_root": { "type": "string", "maxLength": 2048 },
                "thread_id": { "type": "string" },
                "source_agent": { "type": "string", "maxLength": 128 }
            }
        }
    })
}

fn schema_update_review() -> Value {
    json!({
        "name": "tower_update_review",
        "description": "Update metadata, priority, or status of an existing Control Tower review item.",
        "inputSchema": {
            "type": "object",
            "additionalProperties": false,
            "required": ["id"],
            "properties": {
                "id": { "type": "string" },
                "kind": { "type": "string", "enum": ["pr", "artifact", "decision", "blocker"] },
                "status": { "type": "string", "enum": ["pending", "in_review", "approved", "changes_requested", "dismissed"] },
                "priority": { "type": "string", "enum": ["critical", "high", "normal", "low"] },
                "title": { "type": "string", "minLength": 1, "maxLength": 200 },
                "summary": { "type": "string", "maxLength": 4000 },
                "target": { "type": "string", "maxLength": 2048 },
                "source_agent": { "type": "string", "maxLength": 128 }
            }
        }
    })
}

fn schema_resolve_review() -> Value {
    json!({
        "name": "tower_resolve_review",
        "description": "Resolve a Control Tower review item with a terminal status (approved, changes_requested, or dismissed) and optional resolution_note.",
        "inputSchema": {
            "type": "object",
            "additionalProperties": false,
            "required": ["id", "status"],
            "properties": {
                "id": { "type": "string" },
                "status": { "type": "string", "enum": ["approved", "changes_requested", "dismissed"] },
                "resolution_note": { "type": "string", "maxLength": 2000 }
            }
        }
    })
}

fn schema_list_inbox() -> Value {
    json!({
        "name": "tower_list_inbox",
        "description": "List Control Tower review inbox items with optional filters and bounded limit (default 50, max 200).",
        "inputSchema": {
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "status": { "type": "string", "enum": ["pending", "in_review", "approved", "changes_requested", "dismissed"] },
                "kind": { "type": "string", "enum": ["pr", "artifact", "decision", "blocker"] },
                "priority": { "type": "string", "enum": ["critical", "high", "normal", "low"] },
                "workspace_root": { "type": "string", "maxLength": 2048 },
                "thread_id": { "type": "string" },
                "include_resolved": { "type": "boolean" },
                "limit": { "type": "integer", "minimum": 1, "maximum": 200 }
            }
        }
    })
}

fn schema_fleet_status() -> Value {
    json!({
        "name": "tower_fleet_status",
        "description": "Return a read-only snapshot of active workspaces, threads, agents, and review inbox counts.",
        "inputSchema": {
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "workspace_root": { "type": "string", "maxLength": 2048 }
            }
        }
    })
}

pub(crate) fn list_tools_response() -> Value {
    json!({
        "tools": [
            schema_upsert_review(),
            schema_update_review(),
            schema_resolve_review(),
            schema_list_inbox(),
            schema_fleet_status()
        ]
    })
}

fn tool_success(payload: Value) -> Value {
    let text = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string());
    json!({
        "isError": false,
        "content": [{ "type": "text", "text": text }],
        "structuredContent": payload
    })
}

fn tool_error(message: impl Into<String>) -> Value {
    json!({
        "isError": true,
        "content": [{ "type": "text", "text": message.into() }]
    })
}

fn encode_tool_result<T: Serialize>(res: Result<T, EngineError>) -> Value {
    match res {
        Ok(value) => match serde_json::to_value(&value) {
            Ok(encoded) => tool_success(encoded),
            Err(err) => tool_error(err.to_string()),
        },
        Err(err) => tool_error(err.to_string()),
    }
}

async fn handle_upsert_tool(
    engine: &dyn GreinEngine,
    default_context: &McpDefaultContext,
    args: Value,
) -> Value {
    let parsed: UpsertReviewToolArgs = match serde_json::from_value(args) {
        Ok(v) => v,
        Err(err) => return tool_error(err.to_string()),
    };
    let input = UpsertReviewItemInput {
        kind: parsed.kind,
        title: parsed.title,
        summary: parsed.summary,
        priority: parsed.priority,
        target: parsed.target,
        dedupe_key: parsed.dedupe_key,
        workspace_root: parsed
            .workspace_root
            .or_else(|| default_context.workspace_root.clone()),
        thread_id: parsed.thread_id.or(default_context.thread_id),
        source_agent: parsed.source_agent,
    };
    encode_tool_result(engine.upsert_review_item(input).await)
}

async fn handle_update_tool(engine: &dyn GreinEngine, args: Value) -> Value {
    let parsed: UpdateReviewToolArgs = match serde_json::from_value(args) {
        Ok(v) => v,
        Err(err) => return tool_error(err.to_string()),
    };
    let input = UpdateReviewItemInput {
        id: parsed.id,
        kind: parsed.kind,
        status: parsed.status,
        priority: parsed.priority,
        title: parsed.title,
        summary: parsed.summary,
        target: parsed.target,
        source_agent: parsed.source_agent,
    };
    encode_tool_result(engine.update_review_item(input).await)
}

async fn handle_resolve_tool(engine: &dyn GreinEngine, args: Value) -> Value {
    let parsed: ResolveReviewToolArgs = match serde_json::from_value(args) {
        Ok(v) => v,
        Err(err) => return tool_error(err.to_string()),
    };
    let input = ResolveReviewItemInput {
        id: parsed.id,
        status: parsed.status,
        resolution_note: parsed.resolution_note,
    };
    encode_tool_result(engine.resolve_review_item(input).await)
}

async fn handle_list_inbox_tool(engine: &dyn GreinEngine, args: Value) -> Value {
    let parsed: ListInboxToolArgs = match serde_json::from_value(args) {
        Ok(v) => v,
        Err(err) => return tool_error(err.to_string()),
    };
    let filter = ReviewInboxFilter {
        status: parsed.status,
        kind: parsed.kind,
        priority: parsed.priority,
        workspace_root: parsed.workspace_root,
        thread_id: parsed.thread_id,
        include_resolved: parsed.include_resolved,
        limit: parsed.limit,
    };
    match engine.list_review_items(filter).await {
        Ok(items) => {
            let counts = compute_review_counts(&items);
            tool_success(json!({ "items": items, "counts": counts }))
        }
        Err(err) => tool_error(err.to_string()),
    }
}

async fn handle_fleet_status_tool(engine: &dyn GreinEngine, args: Value) -> Value {
    let parsed: FleetStatusArgs = match serde_json::from_value(args) {
        Ok(v) => v,
        Err(err) => return tool_error(err.to_string()),
    };
    encode_tool_result(build_fleet_status(engine, parsed.workspace_root.as_deref()).await)
}

pub(crate) enum ToolDispatchResult {
    Handled(Value),
    UnknownTool(String),
}

pub(crate) async fn call_tool(
    engine: &dyn GreinEngine,
    default_context: &McpDefaultContext,
    name: &str,
    arguments: Value,
) -> ToolDispatchResult {
    let args = if arguments.is_null() {
        json!({})
    } else {
        arguments
    };
    match name {
        "tower_upsert_review" => {
            ToolDispatchResult::Handled(handle_upsert_tool(engine, default_context, args).await)
        }
        "tower_update_review" => {
            ToolDispatchResult::Handled(handle_update_tool(engine, args).await)
        }
        "tower_resolve_review" => {
            ToolDispatchResult::Handled(handle_resolve_tool(engine, args).await)
        }
        "tower_list_inbox" => {
            ToolDispatchResult::Handled(handle_list_inbox_tool(engine, args).await)
        }
        "tower_fleet_status" => {
            ToolDispatchResult::Handled(handle_fleet_status_tool(engine, args).await)
        }
        unknown => ToolDispatchResult::UnknownTool(unknown.to_string()),
    }
}
