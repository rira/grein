use std::path::PathBuf;
use std::sync::Arc;

use grein_core::blackboard::{Blackboard, BlackboardEntry};
use grein_core::model::ReviewItemId;
use grein_core::review_inbox::ReviewInboxFilter;
use grein_core::storage::sqlite::SqliteStorage;
use serde_json::{json, Value};

use crate::engine::GreinEngine;

use super::tools::{build_fleet_status, compute_review_counts};

pub const URI_TOWER_INBOX: &str = "grein://tower/inbox";
pub const URI_TOWER_INBOX_PREFIX: &str = "grein://tower/inbox/";
pub const URI_TOWER_INBOX_TEMPLATE: &str = "grein://tower/inbox/{id}";
pub const URI_TOWER_FLEET: &str = "grein://tower/fleet";
pub const URI_WORKSPACE_BLACKBOARD: &str = "grein://workspace/blackboard";

const BLACKBOARD_RECENT_PROMPTS_LIMIT: usize = 20;

pub type BlackboardReader = Arc<dyn Fn() -> Vec<BlackboardEntry> + Send + Sync>;

pub(crate) fn read_only_blackboard_reader(db_path: Option<PathBuf>) -> BlackboardReader {
    Arc::new(move || {
        let Some(ref path) = db_path else {
            return Vec::new();
        };
        if !path.is_file() {
            return Vec::new();
        }
        let Ok(storage) = SqliteStorage::open_read_only(path) else {
            return Vec::new();
        };
        storage.list_blackboard_entries().unwrap_or_default()
    })
}

pub(crate) fn list_resources_response() -> Value {
    json!({
        "resources": [
            {
                "uri": URI_TOWER_INBOX,
                "name": "Control Tower Review Inbox",
                "description": "Read-only list of review items and status counts in the grein Control Tower inbox.",
                "mimeType": "application/json"
            },
            {
                "uri": URI_TOWER_FLEET,
                "name": "Control Tower Fleet Status",
                "description": "Read-only snapshot of workspaces, threads, agents, and review inbox counts.",
                "mimeType": "application/json"
            },
            {
                "uri": URI_WORKSPACE_BLACKBOARD,
                "name": "Workspace Blackboard and Context",
                "description": "Read-only workspace blackboard entries and active workspace context snapshot.",
                "mimeType": "application/json"
            }
        ]
    })
}

pub(crate) fn list_resource_templates_response() -> Value {
    json!({
        "resourceTemplates": [
            {
                "uriTemplate": URI_TOWER_INBOX_TEMPLATE,
                "name": "Control Tower Review Item",
                "description": "Read-only details for a single review item identified by UUID.",
                "mimeType": "application/json"
            }
        ]
    })
}

pub(crate) enum ResourceReadError {
    InvalidParams(String),
    NotFound(String),
    Internal(String),
}

fn json_resource_response(uri: &str, payload: &Value) -> Result<Value, ResourceReadError> {
    let text =
        serde_json::to_string(payload).map_err(|e| ResourceReadError::Internal(e.to_string()))?;
    Ok(json!({
        "contents": [
            {
                "uri": uri,
                "mimeType": "application/json",
                "text": text
            }
        ]
    }))
}

pub(crate) async fn read_resource(
    engine: &dyn GreinEngine,
    blackboard_reader: &BlackboardReader,
    uri: &str,
) -> Result<Value, ResourceReadError> {
    if uri == URI_TOWER_INBOX {
        let items = engine
            .list_review_items(ReviewInboxFilter {
                include_resolved: true,
                limit: Some(grein_core::MAX_REVIEW_INBOX_LIMIT),
                ..Default::default()
            })
            .await
            .map_err(|e| ResourceReadError::Internal(e.to_string()))?;
        let counts = compute_review_counts(&items);
        let payload = json!({
            "items": items,
            "counts": counts
        });
        return json_resource_response(uri, &payload);
    }

    if let Some(raw_id) = uri.strip_prefix(URI_TOWER_INBOX_PREFIX) {
        let trimmed = raw_id.trim();
        if trimmed.is_empty() || trimmed.contains('/') {
            return Err(ResourceReadError::InvalidParams(format!(
                "invalid review item id in URI `{uri}`"
            )));
        }
        let item_id: ReviewItemId = serde_json::from_value(Value::String(trimmed.to_string()))
            .map_err(|_| {
                ResourceReadError::InvalidParams(format!("invalid review item UUID `{trimmed}`"))
            })?;
        let item = engine
            .get_review_item(&item_id)
            .await
            .map_err(|e| ResourceReadError::Internal(e.to_string()))?
            .ok_or_else(|| ResourceReadError::NotFound(format!("review item {item_id}")))?;
        let payload =
            serde_json::to_value(&item).map_err(|e| ResourceReadError::Internal(e.to_string()))?;
        return json_resource_response(uri, &payload);
    }

    if uri == URI_TOWER_FLEET {
        let snapshot = build_fleet_status(engine, None)
            .await
            .map_err(|e| ResourceReadError::Internal(e.to_string()))?;
        let payload = serde_json::to_value(&snapshot)
            .map_err(|e| ResourceReadError::Internal(e.to_string()))?;
        return json_resource_response(uri, &payload);
    }

    if uri == URI_WORKSPACE_BLACKBOARD {
        let reader = Arc::clone(blackboard_reader);
        let entries = tokio::task::spawn_blocking(move || (reader)())
            .await
            .unwrap_or_default();
        let markdown = Blackboard::from_entries(entries.clone()).to_markdown();
        let fleet = build_fleet_status(engine, None)
            .await
            .map_err(|e| ResourceReadError::Internal(e.to_string()))?;
        let recent_prompts = engine
            .list_recent_user_prompts(BLACKBOARD_RECENT_PROMPTS_LIMIT)
            .await
            .unwrap_or_default();
        let payload = json!({
            "entries": entries,
            "markdown": markdown,
            "workspaces": fleet.workspaces,
            "recent_prompts": recent_prompts,
            "open_review_count": fleet.review_inbox.open
        });
        return json_resource_response(uri, &payload);
    }

    Err(ResourceReadError::NotFound(format!(
        "unknown resource URI: {uri}"
    )))
}
