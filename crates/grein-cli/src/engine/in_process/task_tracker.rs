use std::collections::HashMap;

use grein_core::port::dto::{PlanEntry, PlanEntryStatus};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
struct TrackedTask {
    id: String,
    entry: PlanEntry,
}

#[derive(Debug, Default)]
pub(super) struct ClaudeTaskTracker {
    tasks: Vec<TrackedTask>,
    next_task_id: u64,
    tool_call_to_task_id: HashMap<String, String>,
    last_emitted: Option<Vec<PlanEntry>>,
}

impl ClaudeTaskTracker {
    pub(super) fn has_active(&self) -> bool {
        self.tasks.iter().any(|t| {
            matches!(
                t.entry.status,
                PlanEntryStatus::Pending | PlanEntryStatus::InProgress
            )
        })
    }

    pub(super) fn clear_if_no_active(&mut self) {
        if !self.has_active() {
            self.tasks.clear();
            self.tool_call_to_task_id.clear();
            self.last_emitted = None;
        }
    }

    pub(super) fn handle_tool_call(
        &mut self,
        tool_call_id: &str,
        tool_name: &str,
        claude_tool_name: Option<&str>,
        raw_input: Option<&Value>,
        args: &Value,
    ) -> Option<Vec<PlanEntry>> {
        let input = resolve_effective_input(raw_input, args)?;
        self.apply_tool_input(tool_call_id, tool_name, claude_tool_name, input, false)
    }

    pub(super) fn handle_tool_update(
        &mut self,
        tool_call_id: &str,
        tool_name: &str,
        claude_tool_name: Option<&str>,
        raw_input: Option<&Value>,
        is_failed: bool,
    ) -> Option<Vec<PlanEntry>> {
        let resolved = resolve_claude_task_tool(tool_name, claude_tool_name)?;
        if is_failed && resolved == TaskToolKind::TaskCreate {
            if let Some(tid) = self.tool_call_to_task_id.remove(tool_call_id) {
                self.tasks.retain(|t| t.id != tid);
                return self.emit_if_changed();
            }
            return None;
        }
        let input = raw_input.filter(|v| !v.is_null())?;
        self.apply_tool_input(tool_call_id, tool_name, claude_tool_name, input, is_failed)
    }

    fn apply_tool_input(
        &mut self,
        tool_call_id: &str,
        tool_name: &str,
        claude_tool_name: Option<&str>,
        input: &Value,
        is_failed: bool,
    ) -> Option<Vec<PlanEntry>> {
        if is_failed {
            return None;
        }
        let kind = resolve_claude_task_tool(tool_name, claude_tool_name)?;
        let changed = match kind {
            TaskToolKind::TodoWrite => self.apply_todo_write(input),
            TaskToolKind::TaskCreate => self.apply_task_create(tool_call_id, input),
            TaskToolKind::TaskUpdate => self.apply_task_update(input),
        };
        if changed {
            self.emit_if_changed()
        } else {
            None
        }
    }

    fn emit_if_changed(&mut self) -> Option<Vec<PlanEntry>> {
        let snapshot: Vec<PlanEntry> = self.tasks.iter().map(|t| t.entry.clone()).collect();
        if self.last_emitted.as_ref() == Some(&snapshot) {
            return None;
        }
        self.last_emitted = Some(snapshot.clone());
        Some(snapshot)
    }

    fn apply_todo_write(&mut self, input: &Value) -> bool {
        let Some(todos) = input.get("todos").and_then(Value::as_array) else {
            return false;
        };
        let mut next = Vec::with_capacity(todos.len());
        for (idx, item) in todos.iter().enumerate() {
            let Some(content) = extract_task_content(item) else {
                continue;
            };
            let raw_status = item
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("pending");
            if is_deleted_status(raw_status) {
                continue;
            }
            let status = parse_task_status(raw_status);
            let priority = extract_optional_str(item, &["priority"]);
            let id = extract_task_id(item).unwrap_or_else(|| format!("todo-{}", idx + 1));
            next.push(TrackedTask {
                id,
                entry: PlanEntry {
                    content,
                    status,
                    priority,
                },
            });
        }
        self.tasks = next;
        self.tool_call_to_task_id.clear();
        true
    }

    fn apply_task_create(&mut self, tool_call_id: &str, input: &Value) -> bool {
        let Some(content) = extract_task_content(input) else {
            return false;
        };
        let raw_status = input
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("pending");
        if is_deleted_status(raw_status) {
            return false;
        }
        let status = parse_task_status(raw_status);
        let priority = extract_optional_str(input, &["priority"]);

        let task_id = if let Some(explicit_id) = extract_task_id(input) {
            explicit_id
        } else if !tool_call_id.is_empty() {
            if let Some(existing) = self.tool_call_to_task_id.get(tool_call_id) {
                existing.clone()
            } else {
                self.next_task_id += 1;
                let id = self.next_task_id.to_string();
                self.tool_call_to_task_id
                    .insert(tool_call_id.to_string(), id.clone());
                id
            }
        } else {
            self.next_task_id += 1;
            self.next_task_id.to_string()
        };

        if let Some(existing) = self.tasks.iter_mut().find(|t| t.id == task_id) {
            existing.entry.content = content;
            if input.get("status").is_some() {
                existing.entry.status = status;
            }
            if priority.is_some() {
                existing.entry.priority = priority;
            }
        } else {
            self.tasks.push(TrackedTask {
                id: task_id,
                entry: PlanEntry {
                    content,
                    status,
                    priority,
                },
            });
        }
        true
    }

    fn apply_task_update(&mut self, input: &Value) -> bool {
        let Some(task_id) = extract_task_id(input) else {
            return false;
        };
        let raw_status = input.get("status").and_then(Value::as_str);
        if raw_status.is_some_and(is_deleted_status) {
            let before = self.tasks.len();
            self.tasks.retain(|t| t.id != task_id);
            self.tool_call_to_task_id.retain(|_, v| v != &task_id);
            return self.tasks.len() != before;
        }

        let content_opt = extract_task_content(input);
        let priority_opt = extract_optional_str(input, &["priority"]);
        let status_opt = raw_status.map(parse_task_status);

        if let Some(existing) = self.tasks.iter_mut().find(|t| t.id == task_id) {
            if let Some(content) = content_opt {
                existing.entry.content = content;
            }
            if let Some(status) = status_opt {
                existing.entry.status = status;
            }
            if let Some(priority) = priority_opt {
                existing.entry.priority = Some(priority);
            }
            return true;
        }

        if let Some(content) = content_opt {
            self.tasks.push(TrackedTask {
                id: task_id,
                entry: PlanEntry {
                    content,
                    status: status_opt.unwrap_or(PlanEntryStatus::Pending),
                    priority: priority_opt,
                },
            });
            return true;
        }
        false
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TaskToolKind {
    TodoWrite,
    TaskCreate,
    TaskUpdate,
}

fn resolve_claude_task_tool(
    tool_name: &str,
    claude_tool_name: Option<&str>,
) -> Option<TaskToolKind> {
    let candidate = claude_tool_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| tool_name.trim());
    match candidate {
        "TodoWrite" => Some(TaskToolKind::TodoWrite),
        "TaskCreate" => Some(TaskToolKind::TaskCreate),
        "TaskUpdate" => Some(TaskToolKind::TaskUpdate),
        _ => None,
    }
}

fn resolve_effective_input<'a>(raw_input: Option<&'a Value>, args: &'a Value) -> Option<&'a Value> {
    raw_input
        .filter(|v| !v.is_null())
        .or_else(|| (!args.is_null()).then_some(args))
}

fn extract_optional_str(val: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| {
        val.get(*k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    })
}

fn extract_task_content(val: &Value) -> Option<String> {
    extract_optional_str(val, &["subject", "content", "title"])
}

fn extract_task_id(val: &Value) -> Option<String> {
    for key in ["taskId", "task_id", "id"] {
        let Some(raw) = val.get(key) else {
            continue;
        };
        if let Some(s) = raw.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            return Some(s.to_string());
        }
        if let Some(n) = raw.as_u64() {
            return Some(n.to_string());
        }
        if let Some(n) = raw.as_i64().filter(|n| *n >= 0) {
            return Some(n.to_string());
        }
    }
    None
}

fn is_deleted_status(raw: &str) -> bool {
    raw.trim().eq_ignore_ascii_case("deleted")
}

fn parse_task_status(raw: &str) -> PlanEntryStatus {
    let normalized = raw.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "cancelled" | "canceled" => PlanEntryStatus::Skipped,
        _ => PlanEntryStatus::parse_lossy(&normalized),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn todowrite_replaces_list_maps_statuses_and_dedups_identical_updates() {
        let mut tracker = ClaudeTaskTracker::default();
        let initial = json!({
            "todos": [
                {"content": "Step A", "status": "completed", "priority": "high"},
                {"content": "Step B", "status": "in_progress"},
                {"content": "Step C", "status": "cancelled"}
            ]
        });
        let emitted = tracker
            .handle_tool_call(
                "tc-1",
                "TodoWrite",
                Some("TodoWrite"),
                Some(&initial),
                &Value::Null,
            )
            .expect("initial TodoWrite emits");
        assert_eq!(
            emitted,
            vec![
                PlanEntry {
                    content: "Step A".into(),
                    status: PlanEntryStatus::Completed,
                    priority: Some("high".into()),
                },
                PlanEntry {
                    content: "Step B".into(),
                    status: PlanEntryStatus::InProgress,
                    priority: None,
                },
                PlanEntry {
                    content: "Step C".into(),
                    status: PlanEntryStatus::Skipped,
                    priority: None,
                },
            ]
        );
        assert!(tracker.has_active());

        // Identical ToolCallUpdate does not re-emit
        assert_eq!(
            tracker.handle_tool_update(
                "tc-1",
                "TodoWrite",
                Some("TodoWrite"),
                Some(&initial),
                false
            ),
            None
        );

        let cleared = json!({"todos": []});
        let empty = tracker
            .handle_tool_call("tc-2", "TodoWrite", None, Some(&cleared), &Value::Null)
            .expect("empty TodoWrite emits");
        assert!(empty.is_empty());
        assert!(!tracker.has_active());
    }

    #[test]
    fn task_create_update_delete_and_idempotency() {
        let mut tracker = ClaudeTaskTracker::default();
        let create1 = json!({"subject": "First task", "priority": "high"});
        let e1 = tracker
            .handle_tool_call(
                "tc-c1",
                "",
                Some("TaskCreate"),
                Some(&create1),
                &Value::Null,
            )
            .expect("create 1");
        assert_eq!(e1.len(), 1);
        assert_eq!(e1[0].content, "First task");
        assert_eq!(e1[0].status, PlanEntryStatus::Pending);

        // Repeated raw_input on ToolCallUpdate for same tool_call_id must not duplicate
        assert_eq!(
            tracker.handle_tool_update("tc-c1", "", Some("TaskCreate"), Some(&create1), false),
            None
        );

        let create2 = json!({"subject": "Second task"});
        let e2 = tracker
            .handle_tool_call("tc-c2", "TaskCreate", None, Some(&create2), &Value::Null)
            .expect("create 2");
        assert_eq!(e2.len(), 2);

        let upd1 = json!({"taskId": 1, "status": "completed"});
        let e3 = tracker
            .handle_tool_update("tc-u1", "TaskUpdate", None, Some(&upd1), false)
            .expect("update 1");
        assert_eq!(e3[0].status, PlanEntryStatus::Completed);

        let del2 = json!({"taskId": "2", "status": "deleted"});
        let e4 = tracker
            .handle_tool_call("tc-u2", "TaskUpdate", None, Some(&del2), &Value::Null)
            .expect("delete 2");
        assert_eq!(e4.len(), 1);
        assert_eq!(e4[0].content, "First task");
        assert!(!tracker.has_active());
    }

    #[test]
    fn failed_task_create_rolls_back_and_clear_if_no_active_preserves_running() {
        let mut tracker = ClaudeTaskTracker::default();
        let create1 = json!({"subject": "Will fail"});
        assert!(tracker
            .handle_tool_call("tc-f1", "TaskCreate", None, Some(&create1), &Value::Null)
            .is_some());
        let rolled_back = tracker
            .handle_tool_update("tc-f1", "TaskCreate", None, None, true)
            .expect("rollback emits");
        assert!(rolled_back.is_empty());

        let create2 = json!({"subject": "Active across turns", "status": "in_progress"});
        assert!(tracker
            .handle_tool_call("tc-a1", "TaskCreate", None, Some(&create2), &Value::Null)
            .is_some());
        tracker.clear_if_no_active();
        assert!(tracker.has_active());
    }
}
